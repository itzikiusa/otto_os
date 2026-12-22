<script lang="ts">
  // Analysis tab — multi-provider per-lens config, summarizer select, live polling.
  const ANALYSIS_COLLATOR = getCollator(); import { rel } from '../../lib/stores/now.svelte';
  import type { Poller } from '../../lib/poll'; import { getCollator } from '../../lib/intlCache'; import { safeJsonParseObject } from '../../lib/safeJson';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte'; import { usePageActive } from '../../lib/pageActive.svelte'; const isPageActive = usePageActive();
  import { untrack } from 'svelte';
  import { product } from '../../lib/stores/product.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import { runStatus, type StatusInfo } from '../../lib/status';
  /** Shared run vocabulary (lib/status.ts); `partial` (some agents failed)
   *  is analysis-specific and reads as a warning. */
  function anStatus(s: string): StatusInfo {
    return s === 'partial' ? { key: 'partial', label: 'Partial', tone: 'warning' } : runStatus(s);
  }
  import { toasts } from '../../lib/toast.svelte';
  import { runStateLabel } from '../../lib/labels';
  import { loadErrorText } from '../../lib/loadError';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { toastError } from '../../lib/toastError';
  import type { ProductAnalysis, ProductAnalysisDetail, ProductAnalysisAgent } from './types';
  import type { ProductLens } from '../../lib/api/types';

  // ── Lens definitions ─────────────────────────────────────────────────────────
  // The lens catalog is fetched from GET /workspaces/{id}/product/lenses so the
  // set of offered checks (and their defaults) is backend-curated and stays in
  // sync with the bundled product skills. If that fetch fails or returns empty
  // we fall back to this hardcoded trio so the tab never breaks.
  const FALLBACK_LENSES: ProductLens[] = [
    { skill: 'po-story-overview',           label: 'PO Overview',          description: '', default_on: true },
    { skill: 'story-architecture-overview', label: 'Architecture',         description: '', default_on: true },
    { skill: 'story-clarifying-questions',  label: 'Clarifying questions', description: '', default_on: true },
  ];

  let lenses = $state<ProductLens[]>(FALLBACK_LENSES);

  // ── Provider state (fetched from /meta) ──────────────────────────────────────
  let availableProviders = $state<string[]>(['claude']);
  let configLoaded = $state(false);

  // ── Per-lens UI state (keyed by lens skill; rebuilt from `lenses`) ────────────
  // Whether each lens is enabled.
  let lensEnabled = $state<Record<string, boolean>>({});
  // Selected providers per lens (multi-select chips).
  let lensProviders = $state<Record<string, string[]>>({});

  let summarizerProvider = $state<string>(defaultAgentProvider());

  /** Load the provider list (/meta) and the lens catalog, then (re)build the
   *  per-lens enabled/provider maps as fresh objects keyed by the returned
   *  lenses, clamping providers to what's actually available. Plain async fn
   *  (NOT a $derived) so mutating $state here is safe. */
  async function initConfig(): Promise<void> {
    if (configLoaded) return;

    // Agent providers from the live registry (built-ins + custom, e.g. grok),
    // minus the shell pseudo-provider. Single source of truth — no re-fetch.
    availableProviders = agentProviders();

    // Lens catalog (curated, backend-driven). Fall back to the trio on any
    // failure or empty result so the tab is always usable.
    try {
      const fetched = await product.loadLenses();
      if (Array.isArray(fetched) && fetched.length > 0) lenses = fetched;
    } catch {
      // keep FALLBACK_LENSES
    }

    // Honor the configured default agent (Settings → Providers), else claude.
    const defaultPick = defaultAgentProvider();

    // Build fresh maps keyed by the live lens list — never carry stale keys.
    lensEnabled = Object.fromEntries(lenses.map((l) => [l.skill, l.default_on]));
    lensProviders = Object.fromEntries(lenses.map((l) => [l.skill, [defaultPick]]));

    if (!availableProviders.includes(summarizerProvider)) {
      summarizerProvider = defaultPick;
    }
    configLoaded = true;
  }

  // ── Focus input ───────────────────────────────────────────────────────────────
  let focusText = $state<string>('');

  // ── Other UI state ────────────────────────────────────────────────────────────
  let running = $state(false);
  let loadingHistory = $state(false);
  let historyLoaded = $state(false);
  let activeDetail = $state.raw<ProductAnalysisDetail | null>(null);
  let activeId = $state<string | null>(null);
  // Loading / failure of the picked past run's detail, shown inline in the run
  // area (a failure used to toast and leave the "start a new run" invitation).
  let detailLoading = $state(false);
  let detailError = $state<string | null>(null);
  let collapsed = $state<Record<string, boolean>>({});

  // ── Load provider list + lens catalog on mount ────────────────────────────────
  $effect(() => {
    void initConfig();
    return () => {};
  });

  // ── Polling ────────────────────────────────────────────────────────────────────
  let pollTimer: Poller | null = null;
  const POLL_INTERVAL_MS = 3000;
  // Overall bound: lenses and the summarizer each time out server-side after
  // 10 min, so 30 min of "running" means Otto can no longer tell — say so.
  const POLL_MAX_MS = 30 * 60_000;
  // Consecutive failed reads before the waiting state names the cause.
  const POLL_FAIL_SHOWN = 2;
  let viewGeneration = 0;
  let readSequence = 0;
  let pollStartedAt = 0;
  let polling = $state(false);
  let pollFailures = $state(0);
  let lastPollError = $state<string | null>(null);
  /** Why polling stopped for analysis `id` (403/404, or the overall bound). */
  let pollStopped = $state<{ id: string; text: string } | null>(null);

  function clearPoll(invalidate = true): void {
    if (invalidate) ++viewGeneration;
    polling = false;
    if (pollTimer !== null) {
      pollTimer.stop();
      pollTimer = null;
    }
  }

  function isTerminal(status: string): boolean {
    return status === 'done' || status === 'error' || status === 'partial';
  }

  async function pollOnce(): Promise<void> {
    if (!activeId || detailLoading) return;
    const id = activeId;
    if (polling && Date.now() - pollStartedAt > POLL_MAX_MS) {
      const cause = pollFailures > 0 ? lastPollError : null;
      clearPoll();
      pollStopped = { id, text: cause ? `Couldn’t check for the analysis results: ${cause}` : 'Stopped checking after 30 minutes. The analysis may still be running.' };
      return;
    }
    const generation = viewGeneration;
    const request = ++readSequence;
    const owned = product.captureSelection();
    try {
      const detail = await product.getAnalysis(id);
      if (!owned() || generation !== viewGeneration || id !== activeId || request !== readSequence) return;
      activeDetail = detail;
      product.analyses = product.analyses.map((a) => a.id === id ? detail.analysis : a);
      pollFailures = 0;
      lastPollError = null;
      pollStopped = null;
      if (isTerminal(detail.analysis.status)) clearPoll(false);
    } catch (e) {
      if (!owned() || generation !== viewGeneration || id !== activeId || request !== readSequence || !polling) return;
      pollFailures++;
      lastPollError = loadErrorText(e);
      // Gone (404) or no longer readable (403): re-polling can't recover — stop
      // and say why, instead of leaving "running" on screen forever.
      const status = (e as { status?: unknown } | null)?.status;
      if (status === 403 || status === 404) {
        clearPoll();
        pollStopped = { id, text: `Couldn’t check progress: ${lastPollError}` };
      }
    }
  }

  function startPolling(id: string): void {
    clearPoll();
    if (activeId !== id) activeDetail = null;
    activeId = id;
    detailLoading = false;
    detailError = null;
    polling = true;
    pollStartedAt = Date.now();
    pollFailures = 0;
    lastPollError = null;
    pollStopped = null;
    // Immediate first poll, then a settle-then-schedule chain: `product_changed`
    // (onSectionChange, below) settles it; 15 s safety net while events flow,
    // POLL_INTERVAL_MS while the event socket is down.
    pollTimer = pageLiveQuery({ run: () => pollOnce(), on: [], fallbackMs: POLL_INTERVAL_MS, safetyMs: 15_000, jitter: 0 }, isPageActive);
  }

  // Subscribe to `product_changed { section: 'analysis' }` WS events so we can
  // clear the poll and refresh immediately instead of waiting for the next tick.
  $effect(() => {
    const off = product.onSectionChange('analysis', (_status: string) => {
      void pollOnce(); // final refresh
    });
    return off;
  });

  // Stop polling when story changes or tab unmounts.
  $effect(() => {
    product.selectedId;
    return () => { clearPoll(); };
  });

  // ── Story / derived ────────────────────────────────────────────────────────────
  const story = $derived(product.detail?.story ?? null);

  $effect(() => {
    // Depend ONLY on the selected story. Everything else is wrapped in untrack:
    // `loadHistory()` reads `historyLoaded` (its early-return guard) and we reset
    // `historyLoaded = false` here, so without untrack this effect would depend on
    // the very flag it flips → it self-retriggers on every load, hammering
    // GET /analyses in a tight loop (and saturating the browser's per-host
    // connection pool, which starved the other tabs' fetches).
    product.selectedId;
    untrack(() => {
      activeDetail = null;
      activeId = null;
      pollStopped = null;
      detailLoading = false;
      detailError = null;
      running = false;
      historyLoaded = false;
      collapsed = {};
      clearPoll();
      // Eagerly prime the run-history list so the History <select> is already
      // populated the first time it's opened. A native <select> paints its option
      // list at open time, so the old lazy `onfocus` fetch resolved too late — the
      // first open showed an empty list and the runs only appeared on the second
      // open. historyLoaded was just reset above, so this won't early-return.
      void loadHistory();
    });
  });

  function toggleLens(skill: string): void {
    lensEnabled[skill] = !lensEnabled[skill];
  }

  function toggleLensProvider(skill: string, provider: string): void {
    const cur = lensProviders[skill] ?? [];
    if (cur.includes(provider)) {
      lensProviders[skill] = cur.filter((p) => p !== provider);
    } else {
      lensProviders[skill] = [...cur, provider];
    }
  }

  // Derived: can we run?
  const canRun = $derived(
    lenses.some(
      (l) => lensEnabled[l.skill] && (lensProviders[l.skill]?.length ?? 0) > 0
    )
  );

  async function runAnalysis(): Promise<void> {
    if (running || !canRun) return;
    const agents = lenses.filter(
      (l) => lensEnabled[l.skill] && (lensProviders[l.skill]?.length ?? 0) > 0
    ).map((l) => ({
      skill: l.skill,
      name: l.label,
      providers: lensProviders[l.skill],
    }));
    const owned = product.captureSelection();
    const generation = viewGeneration;
    running = true;
    try {
      const trimmedFocus = focusText.trim() || undefined;
      const analysis = await product.analyze({
        agents,
        summarizer_provider: summarizerProvider || defaultAgentProvider(),
        focus: trimmedFocus,
      });
      if (owned() && generation === viewGeneration) startPolling(analysis.id);
    } catch (e) {
      if (owned()) toastError('Couldn’t start the analysis', e);
    } finally {
      if (owned()) running = false;
    }
  }

  let historyError = $state<string | null>(null);

  async function loadHistory(): Promise<void> {
    if (historyLoaded) return;
    loadingHistory = true;
    historyError = null;
    const sid = product.selectedId;
    const owned = product.captureSelection();
    try {
      await product.loadAnalyses();
      if (!owned()) return;
      historyLoaded = true;
      // Open on the latest run, not on an empty "select a past run" pane.
      if (!activeId && !running && product.selectedId === sid && product.analyses.length > 0) {
        const latest = product.analyses.reduce((best, cur) => (ANALYSIS_COLLATOR.compare(cur.created_at ?? '', best.created_at ?? '') > 0 ? cur : best));
        void selectHistory(latest);
      }
    } catch (e) {
      if (owned()) historyError = loadErrorText(e);
    } finally {
      if (owned()) loadingHistory = false;
    }
  }

  async function selectHistory(a: ProductAnalysis): Promise<void> {
    await selectRun(a.id);
  }

  /** Load a past run into the run area. Re-picking the run whose load failed
   *  (or whose detail isn't on screen) retries it; the loaded one is a no-op. */
  async function selectRun(id: string): Promise<void> {
    if (id === activeId && activeDetail) return;
    clearPoll();
    activeId = id;
    pollStopped = null;
    activeDetail = null;
    detailError = null;
    detailLoading = true;
    const generation = viewGeneration;
    const request = ++readSequence;
    const owned = product.captureSelection();
    const current = () => owned() && generation === viewGeneration && activeId === id && request === readSequence;
    try {
      const detail = await product.getAnalysis(id);
      if (!current()) return;
      activeDetail = detail;
      product.analyses = product.analyses.map((a) => a.id === id ? detail.analysis : a);
      if (!isTerminal(detail.analysis.status)) startPolling(id);
    } catch (e) {
      if (current()) detailError = loadErrorText(e);
    } finally {
      if (current()) detailLoading = false;
    }
  }

  function retrySelect(): void {
    if (activeId) void selectRun(activeId);
  }

  // Inline terminal state — multiple may be open at once, keyed by session id.
  // NOTE: No ws.openSession() here — the inline <LazyTerminal sessionId={...} />
  // connects directly by id. Calling openSession would push it into the Agents
  // grid sidebar which we don't want.
  let openTerminals = $state<Set<string>>(new Set());
  function toggleTerminal(sid: string): void {
    const next = new Set(openTerminals);
    if (next.has(sid)) next.delete(sid);
    else next.add(sid);
    openTerminals = next;
  }

  // ── Per-agent retry ───────────────────────────────────────────────────────
  // Tracks which agent IDs currently have a retry in-flight.
  let retryingAgents = $state<Set<string>>(new Set());

  async function retryAgent(analysisId: string, agentId: string, agentName: string): Promise<void> {
    if (retryingAgents.has(agentId)) return;
    const next = new Set(retryingAgents);
    next.add(agentId);
    retryingAgents = next;
    const owned = product.captureSelection();
    const generation = viewGeneration;
    try {
      await product.retryAgent(analysisId, agentId);
      toasts.info(`Re-running ${agentName}…`);
      // Resume polling so results refresh automatically.
      if (owned() && generation === viewGeneration && analysisId === activeId) startPolling(analysisId);
    } catch (e) {
      toastError('Couldn’t retry the analysis', e);
    } finally {
      const done = new Set(retryingAgents);
      done.delete(agentId);
      retryingAgents = done;
    }
  }

  // ── Per-agent stop (manual override for a running/waiting agent) ────────────
  let stoppingAgents = $state<Set<string>>(new Set());

  async function stopAgent(analysisId: string, agentId: string, agentName: string): Promise<void> {
    if (stoppingAgents.has(agentId)) return;
    const next = new Set(stoppingAgents);
    next.add(agentId);
    stoppingAgents = next;
    try {
      await product.stopAgent(analysisId, agentId);
      toasts.info(`Stopped ${agentName}`);
      // Refresh so the stopped (errored) state shows immediately.
      void pollOnce();
    } catch (e) {
      toastError('Couldn’t stop the analysis', e);
    } finally {
      const done = new Set(stoppingAgents);
      done.delete(agentId);
      stoppingAgents = done;
    }
  }

  // ── Findings parsing ──────────────────────────────────────────────────────────

  interface OpenQuestion { text: string; rationale: string; category: string; }
  interface SuggestedLearning { kind: string; title: string; body: string; }
  interface Findings {
    summary?: string;
    related_repos?: string[];
    functionalities?: string[];
    integration_points?: string[];
    risks?: string[];
    open_questions?: OpenQuestion[];
    suggested_learnings?: SuggestedLearning[];
  }

  function parseFindings(json: string | null): Findings | null {
    if (!json) return null;
    const p = safeJsonParseObject<Record<string, unknown>>(json, {}); return Object.keys(p).length ? (p as unknown as Findings) : null;
  }

  function toggleCollapse(key: string): void {
    collapsed = { ...collapsed, [key]: !collapsed[key] };
  }

  function fmtDate(s: string | null): string {
    if (!s) return '';
    try { return rel(s); } catch { return s; }
  }

  // Separate summarizer agent from regular lens agents
  const currentAgents = $derived(activeDetail?.agents ?? []);
  const summarizerAgent = $derived(
    currentAgents.find((a) => a.skill === 'summarizer' || a.name?.toLowerCase().startsWith('summarizer'))
  );
  const lensAgents = $derived(
    currentAgents.filter((a) => a !== summarizerAgent)
  );
  const currentAnalysis = $derived(activeDetail?.analysis ?? null);
  const analysisStatus = $derived(currentAnalysis?.status ?? '');
</script>

<!-- One ALWAYS-mounted live region for progress-check failures: a region
     inserted together with its text is silent in VoiceOver/WebKit
     (accessibility-responsive-4-09). The visible note below is not a region. -->
<span class="sr-only" role="status">{pollStopped && pollStopped.id === activeId ? pollStopped.text : polling && pollFailures >= POLL_FAIL_SHOWN && lastPollError ? `Couldn’t check progress: ${lastPollError}` : ''}</span>

{#if !story}
  <div class="muted">No story selected.</div>
{:else}
  <div class="analysis-tab">

    <!-- ── Run panel ───────────────────────────────────────────────────────── -->
    <section class="run-panel card">
      <div class="run-header">
        <span class="section-head">Configure</span>
      </div>

      <div class="lens-grid">
        {#each lenses as lens (lens.skill)}
          <div class="lens-row" class:lens-disabled={!lensEnabled[lens.skill]}>
            <!-- Enable toggle -->
            <label class="lens-toggle" title={lens.description || lens.label}>
              <input
                type="checkbox"
                checked={lensEnabled[lens.skill]}
                onchange={() => toggleLens(lens.skill)}
                disabled={running}
              />
              <span class="lens-name">{lens.label}</span>
            </label>

            <!-- Provider chips -->
            <div class="chip-group" class:chips-muted={!lensEnabled[lens.skill]}>
              {#each availableProviders as p (p)}
                <button
                  class="chip"
                  class:accent={(lensProviders[lens.skill] ?? []).includes(p)}
                  aria-pressed={(lensProviders[lens.skill] ?? []).includes(p)}
                  disabled={running || !lensEnabled[lens.skill]}
                  onclick={() => toggleLensProvider(lens.skill, p)}
                  title={harnessLabel(p)}
                >
                  {harnessLabel(p)}
                </button>
              {/each}
            </div>
          </div>
        {/each}
      </div>

      <!-- Focus input -->
      <div class="focus-wrap">
        <label class="field-label" for="focus-input">Focus <span class="focus-optional">(optional)</span></label>
        <textarea dir="auto"
          id="focus-input"
          class="grow focus-input"
          style:--min-rows={3}
          placeholder="What to focus on — e.g. 'security implications' or 'edge cases around payments'"
          bind:value={focusText}
          disabled={running}
        ></textarea>
      </div>

      <!-- Bottom row: summarizer + run button -->
      <div class="bottom-row">
        <div class="summarizer-wrap">
          <label class="field-label" for="summarizer-sel">Summarizer</label>
          <select
            id="summarizer-sel"
            class="small-select"
            bind:value={summarizerProvider}
            disabled={running}
          >
            {#each availableProviders as p (p)}
              <option value={p}>{harnessLabel(p)}</option>
            {/each}
          </select>
        </div>

        <button
          class="btn primary"
          onclick={runAnalysis}
          disabled={running || !canRun}
          title={!running && !canRun ? 'Enable at least one lens and pick a provider for it' : undefined}
        >
          {running ? 'Starting…' : 'Run analysis'}
        </button>
      </div>
    </section>

    <!-- ── History selector ─────────────────────────────────────────────────── -->
    <section class="history-row">
      <span class="field-label">History</span>
      <select aria-label="Analysis history"
        class="hist-select"
        onfocus={loadHistory}
        onchange={(e) => {
          const id = (e.target as HTMLSelectElement).value;
          const found = product.analyses.find((a) => a.id === id);
          if (found) void selectHistory(found);
        }}
        disabled={loadingHistory}
        value={activeId ?? ''}
      >
        <option value="">— select a past run —</option>
        {#each product.analyses as a (a.id)}
          <option value={a.id}>
            {fmtDate(a.created_at)} · {runStateLabel(a.status)}
          </option>
        {/each}
      </select>
      {#if loadingHistory}
        <span class="spinner" role="img" aria-label="Loading past runs" title="Loading past runs"></span>
      {:else if historyError}
        <LoadState what="past runs" variant="compact" error={historyError} empty onretry={() => void loadHistory()} />
      {:else if historyLoaded && product.analyses.length === 0}
        <span class="dim-sm">No runs yet — configure the lenses above and run the first analysis.</span>
      {/if}
    </section>

    <!-- ── Poll health: a failing or abandoned check says why, with a way back. -->
    {#if pollStopped && pollStopped.id === activeId}
      <div class="poll-note">
        <Icon name="warning" size={12} /> {pollStopped.text}
        <button class="btn small" onclick={() => { if (activeId) startPolling(activeId); }}>Check again</button>
      </div>
    {:else if polling && pollFailures >= POLL_FAIL_SHOWN && lastPollError}
      <div class="poll-note">
        <Icon name="warning" size={12} /> Couldn’t check progress: {lastPollError}
        <button class="btn small" onclick={() => pollTimer?.now()}>Check again</button>
      </div>
    {/if}

    <!-- ── Active run area ──────────────────────────────────────────────────── -->
    {#if activeDetail}

      <!-- Synthesized summary (top, once done/partial) -->
      {#if (analysisStatus === 'done' || analysisStatus === 'partial') && currentAnalysis?.summary}
        <section class="synthesis-card card">
          <div class="section-head">Synthesized summary</div>
          {#if summarizerAgent}
            <div class="summarizer-badge">
              <span class="rp-status-pill" data-status={summarizerAgent.status}><StatusBadge status={anStatus(summarizerAgent.status)} /></span>
              {#if summarizerAgent.session_id}
                <button
                  class="btn small ghost"
                  onclick={() => toggleTerminal(summarizerAgent!.session_id!)}
                  title="Open summarizer session"
                >
                  {openTerminals.has(summarizerAgent.session_id) ? 'Hide' : 'Open'} session
                </button>
              {/if}
            </div>
          {/if}
          {#if summarizerAgent?.session_id && openTerminals.has(summarizerAgent.session_id)}
            <div class="rp-term">
              {#key summarizerAgent.session_id}
                <LazyTerminal sessionId={summarizerAgent.session_id} forceDark preferDom resumeOnOpen={false} />
              {/key}
            </div>
          {/if}
          <p class="synthesis-body">{currentAnalysis.summary}</p>
        </section>
      {/if}

      <!-- Agent progress rows — mirrors the PR review ReviewAgents card layout. -->
      <section class="agents-section">
        <div class="agents-header">
          <span class="section-head">Agents</span>
          <span class="rp-status-pill" data-status={analysisStatus}><StatusBadge status={anStatus(analysisStatus)} /></span>
        </div>
        <div class="rp-agents">
          {#each currentAgents as agent (agent.id)}
            {@const isLens = agent !== summarizerAgent}
            {@const isRetrying = retryingAgents.has(agent.id)}
            <div class="rp-agent card">
              <div class="rp-agent-top">
                <span class="rp-agent-name">{agent.name || agent.skill}</span>
                <AgentByline provider={agent.provider} model={agent.model} at={agent.finished_at ?? agent.started_at} />
                <span class="grow"></span>
                {#if agent.session_id}
                  <button class="btn small ghost" onclick={() => toggleTerminal(agent.session_id!)}>
                    {openTerminals.has(agent.session_id) ? 'Hide' : 'Open'}
                  </button>
                {/if}
                {#if isLens && (agent.status === 'error' || agent.status === 'done')}
                  <button
                    class="btn small ghost"
                    disabled={isRetrying}
                    onclick={() => retryAgent(currentAnalysis!.id, agent.id, agent.name || agent.skill)}
                    title="Re-run this agent"
                  >{isRetrying ? 'Retrying…' : 'Retry'}</button><!-- ui-guards: allow — re-runs a single agent turn, not a list load -->
                {/if}
                {#if agent.status === 'running' || agent.status === 'waiting'}
                  <button
                    class="btn small ghost"
                    disabled={stoppingAgents.has(agent.id)}
                    onclick={() => stopAgent(currentAnalysis!.id, agent.id, agent.name || agent.skill)}
                    title="Stop this agent"
                  >
                    {stoppingAgents.has(agent.id) ? 'Stopping…' : 'Stop'}
                  </button>
                {/if}
                <span class="rp-status-pill" data-status={agent.status}><StatusBadge status={anStatus(agent.status)} /></span>
              </div>
              {#if agent.error && agent.status === 'error' && !isLens}
                <p class="rp-agent-note error-note">{agent.error}</p>
              {/if}
              {#if agent.status === 'waiting'}
                <p class="rp-agent-waiting">
                  <Icon name="warning" size={12} /> This agent looks blocked on input. Click <strong>Open</strong> to view its
                  session and respond (e.g. approve folder access).
                </p>
              {/if}
              {#if agent.session_id && openTerminals.has(agent.session_id)}
                <div class="rp-term">
                  {#key agent.session_id}
                    <LazyTerminal sessionId={agent.session_id} forceDark preferDom resumeOnOpen={false} />
                  {/key}
                </div>
              {/if}
            </div>
          {/each}
        </div>
      </section>

      <!-- Per-lens findings -->
      {#each lensAgents as agent (agent.id)}
        {#if agent.status === 'done' && agent.findings_json}
          {@const findings = parseFindings(agent.findings_json)}
          {#if findings}
            <section class="findings-card card">
              <div class="findings-header">
                <span class="findings-who">
                  <span class="findings-agent-name">{agent.name || agent.skill}</span>
                  <AgentByline provider={agent.provider} model={agent.model} at={agent.finished_at} />
                </span>
                <div class="findings-right">
                  {#if agent.session_id}
                    <button
                      class="btn small ghost"
                      onclick={() => toggleTerminal(agent.session_id!)}
                      title="Open session"
                    >
                      {openTerminals.has(agent.session_id) ? 'Hide' : 'Open'}
                    </button>
                  {/if}
                  {#if currentAnalysis}
                    <button
                      class="btn small ghost"
                      disabled={retryingAgents.has(agent.id)}
                      onclick={() => retryAgent(currentAnalysis!.id, agent.id, agent.name || agent.skill)}
                      title="Re-run this agent"
                    >{retryingAgents.has(agent.id) ? 'Retrying…' : 'Retry'}</button><!-- ui-guards: allow — re-runs a single agent turn, not a list load -->
                  {/if}
                  <span class="rp-status-pill" data-status="done"><StatusBadge status={anStatus('done')} /></span>
                </div>
              </div>

              {#if agent.session_id && openTerminals.has(agent.session_id)}
                <div class="rp-term">
                  {#key agent.session_id}
                    <LazyTerminal sessionId={agent.session_id} forceDark preferDom resumeOnOpen={false} />
                  {/key}
                </div>
              {/if}

              {#if findings.summary}
                <p class="findings-summary">{findings.summary}</p>
              {/if}

              <!-- Related repos -->
              {#if findings.related_repos && findings.related_repos.length > 0}
                {@const key = agent.id + ':repos'}
                <div class="collapsible">
                  <button class="coll-trigger" onclick={() => toggleCollapse(key)}>
                    <span class="coll-arrow" aria-hidden="true"><Icon name={collapsed[key] ? 'chevronRight' : 'chevronDown'} size={12} /></span>
                    Related repos
                    <span class="coll-count">({findings.related_repos.length})</span>
                  </button>
                  {#if !collapsed[key]}
                    <ul class="findings-list">
                      {#each findings.related_repos as repo}
                        <li class="mono-sm">{repo}</li>
                      {/each}
                    </ul>
                  {/if}
                </div>
              {/if}

              <!-- Functionalities -->
              {#if findings.functionalities && findings.functionalities.length > 0}
                {@const key = agent.id + ':func'}
                <div class="collapsible">
                  <button class="coll-trigger" onclick={() => toggleCollapse(key)}>
                    <span class="coll-arrow" aria-hidden="true"><Icon name={collapsed[key] ? 'chevronRight' : 'chevronDown'} size={12} /></span>
                    Functionalities
                    <span class="coll-count">({findings.functionalities.length})</span>
                  </button>
                  {#if !collapsed[key]}
                    <ul class="findings-list">
                      {#each findings.functionalities as f}
                        <li>{f}</li>
                      {/each}
                    </ul>
                  {/if}
                </div>
              {/if}

              <!-- Integration points -->
              {#if findings.integration_points && findings.integration_points.length > 0}
                {@const key = agent.id + ':int'}
                <div class="collapsible">
                  <button class="coll-trigger" onclick={() => toggleCollapse(key)}>
                    <span class="coll-arrow" aria-hidden="true"><Icon name={collapsed[key] ? 'chevronRight' : 'chevronDown'} size={12} /></span>
                    Integration points
                    <span class="coll-count">({findings.integration_points.length})</span>
                  </button>
                  {#if !collapsed[key]}
                    <ul class="findings-list">
                      {#each findings.integration_points as ip}
                        <li>{ip}</li>
                      {/each}
                    </ul>
                  {/if}
                </div>
              {/if}

              <!-- Risks -->
              {#if findings.risks && findings.risks.length > 0}
                {@const key = agent.id + ':risks'}
                <div class="collapsible">
                  <button class="coll-trigger" onclick={() => toggleCollapse(key)}>
                    <span class="coll-arrow" aria-hidden="true"><Icon name={collapsed[key] ? 'chevronRight' : 'chevronDown'} size={12} /></span>
                    Risks
                    <span class="coll-count">({findings.risks.length})</span>
                  </button>
                  {#if !collapsed[key]}
                    <ul class="findings-list risk-list">
                      {#each findings.risks as risk}
                        <li>{risk}</li>
                      {/each}
                    </ul>
                  {/if}
                </div>
              {/if}

              <!-- Open questions -->
              {#if findings.open_questions && findings.open_questions.length > 0}
                {@const key = agent.id + ':oq'}
                <div class="collapsible">
                  <button class="coll-trigger" onclick={() => toggleCollapse(key)}>
                    <span class="coll-arrow" aria-hidden="true"><Icon name={collapsed[key] ? 'chevronRight' : 'chevronDown'} size={12} /></span>
                    Open questions
                    <span class="coll-count">({findings.open_questions.length})</span>
                  </button>
                  {#if !collapsed[key]}
                    <ul class="findings-list question-list">
                      {#each findings.open_questions as q}
                        <li>
                          <span class="q-text">{q.text}</span>
                          {#if q.category}
                            <span class="q-cat">{q.category}</span>
                          {/if}
                        </li>
                      {/each}
                    </ul>
                  {/if}
                </div>
              {/if}

              <!-- Suggested learnings -->
              {#if findings.suggested_learnings && findings.suggested_learnings.length > 0}
                {@const key = agent.id + ':sl'}
                <div class="collapsible">
                  <button class="coll-trigger" onclick={() => toggleCollapse(key)}>
                    <span class="coll-arrow" aria-hidden="true"><Icon name={collapsed[key] ? 'chevronRight' : 'chevronDown'} size={12} /></span>
                    Suggested learnings
                    <span class="coll-count">({findings.suggested_learnings.length})</span>
                  </button>
                  {#if !collapsed[key]}
                    <div class="sl-hint">
                      <span class="sl-hint-text">Saved to your Learnings knowledge base as suggestions — open the Learnings tab to review and Accept them.</span>
                      <button class="sl-hint-btn" onclick={() => { product.view = 'learnings'; }}>
                        Open Learnings
                      </button>
                    </div>
                    <div class="sl-list">
                      {#each findings.suggested_learnings as sl}
                        <div class="sl-item">
                          <div class="sl-header">
                            <span class="sl-kind">{sl.kind}</span>
                            <span class="sl-title">{sl.title}</span>
                          </div>
                          {#if sl.body}
                            <p class="sl-body">{sl.body}</p>
                          {/if}
                        </div>
                      {/each}
                    </div>
                  {/if}
                </div>
              {/if}
            </section>
          {/if}
        {:else if agent.status === 'error'}
          <section class="findings-card card error-card">
            <div class="findings-header">
              <span class="findings-agent-name">{agent.name || agent.skill}</span>
              <div class="findings-right">
                {#if agent.session_id}
                  <button
                    class="btn small ghost"
                    onclick={() => toggleTerminal(agent.session_id!)}
                    title="Open session"
                  >
                    {openTerminals.has(agent.session_id) ? 'Hide' : 'Open'}
                  </button>
                {/if}
                {#if currentAnalysis}
                  <button
                    class="btn small ghost"
                    disabled={retryingAgents.has(agent.id)}
                    onclick={() => retryAgent(currentAnalysis!.id, agent.id, agent.name || agent.skill)}
                    title="Re-run this agent"
                  >{retryingAgents.has(agent.id) ? 'Retrying…' : 'Retry'}</button><!-- ui-guards: allow — re-runs a single agent turn, not a list load -->
                {/if}
                <span class="rp-status-pill" data-status="error"><StatusBadge status={anStatus('error')} /></span>
              </div>
            </div>
            {#if agent.session_id && openTerminals.has(agent.session_id)}
              <div class="rp-term">
                {#key agent.session_id}
                  <LazyTerminal sessionId={agent.session_id} forceDark preferDom resumeOnOpen={false} />
                {/key}
              </div>
            {/if}
            <p class="error-msg">{agent.error ?? 'This agent stopped without reporting a reason.'}</p>
          </section>
        {/if}
      {/each}

    {:else if detailLoading || detailError}
      <!-- A picked past run that is loading or failed to load: never the
           "start a new run" invitation below. -->
      <LoadState what="this analysis run" loading={detailLoading} error={detailError} empty onretry={retrySelect} />
    {:else if !running && !polling && !pollStopped}
      <div class="muted">Configure lenses above and click Run analysis.</div>
    {:else if !pollStopped}
      <div class="muted">Starting analysis…</div>
    {/if}

  </div>
{/if}

<style>
  .poll-note {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    color: var(--warning);
    overflow-wrap: anywhere;
  }
  .muted {
    padding: 24px 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
    font-style: italic;
  }
  .analysis-tab {
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-width: min(860px, 92vw);
    width: 100%;
  }

  /* ── Card ──────────────────────────────────────────────────────── */
  .card {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 12px 14px;
    background: var(--surface);
  }

  /* ── Run panel ─────────────────────────────────────────────────── */
  .run-panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .run-header {
    margin-bottom: 2px;
  }
  .lens-grid {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .lens-row {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 28px;
  }
  .lens-disabled {
    opacity: 0.5;
  }
  .lens-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
    user-select: none;
    min-width: 170px;
  }
  .lens-toggle input {
    accent-color: var(--accent);
    cursor: pointer;
    flex-shrink: 0;
  }
  .lens-name {
    font-size: var(--fs-s);
    color: var(--text);
    white-space: nowrap;
  }

  /* ── Provider chips ─────────────────────────────────────────────── */
  .chip-group {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .chips-muted {
    pointer-events: none;
  }
  .chip:disabled {
    cursor: not-allowed;
  }

  /* ── Focus input ────────────────────────────────────────────────── */
  .focus-wrap {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding-top: 8px;
    border-top: 1px solid var(--border);
    margin-top: 2px;
  }
  .focus-optional {
    font-weight: 400;
    font-size: var(--fs-xs);
    text-transform: none;
    letter-spacing: 0;
    color: var(--text-dim);
  }
  .focus-input {
    resize: vertical;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 6px 8px;
    line-height: 1.5;
    font-family: inherit;
    transition: border-color var(--dur-fast);
  }
  .focus-input:focus {
    outline: none;
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .focus-input:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
  .focus-input::placeholder {
    color: var(--text-dim);
    font-style: italic;
  }

  /* ── Bottom row ─────────────────────────────────────────────────── */
  .bottom-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 10px;
    padding-top: 8px;
    border-top: 1px solid var(--border);
    margin-top: 2px;
  }
  .summarizer-wrap {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .small-select {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 2px 8px;
    height: 26px;
  }

  /* ── History row ──────────────────────────────────────────────── */
  .history-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .hist-select {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 8px; block-size: 26px;
    max-width: 340px;
  }
  .dim-sm {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  /* ── Synthesis card ───────────────────────────────────────────── */
  .synthesis-card {
    border-color: color-mix(in srgb, var(--accent) 30%, var(--border));
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .summarizer-badge {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 2px;
  }
  .synthesis-body {
    margin: 0;
    font-size: var(--fs-m);
    line-height: 1.6;
    color: var(--text);
  }

  /* ── Agents section ───────────────────────────────────────────── */
  .agents-section {
    display: flex;
    flex-direction: column;
    gap: 0;
  }
  .agents-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 8px;
  }
  .section-head {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
  }
  /* ── Agent cards — mirror PR review's ReviewAgents ────────────── */
  .rp-agents {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 4px;
  }
  .rp-agent {
    padding: 8px 12px;
  }
  .rp-agent-top {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .rp-agent-name {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .grow:not(textarea) {
    flex: 1;
  }
  .rp-agent-note {
    margin: 4px 0 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.4;
  }
  .rp-agent-note.error-note {
    color: var(--danger);
    font-family: var(--font-mono);
  }
  .rp-agent-waiting {
    margin: 6px 0 0;
    font-size: var(--fs-xs);
    line-height: 1.45;
    color: var(--warning);
  }

  /* ── Inline terminal — mirror PR review's .rp-term ────────────── */
  .rp-term {
    height: 360px;
    margin: 8px 0 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
    background: var(--term-bg);
  }

  /* ── Status pills — the shared StatusBadge (same as PR review);
     this wrapper is only the layout hook. ─────────────────────────── */
  .rp-status-pill {
    flex-shrink: 0;
    display: inline-flex;
    align-items: center;
  }

  /* ── Findings card ────────────────────────────────────────────── */
  .findings-card {
    display: flex;
    flex-direction: column;
    gap: 0;
  }
  .error-card {
    border-color: color-mix(in srgb, var(--danger) 35%, var(--border));
  }
  .findings-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin-bottom: 8px;
  }
  .findings-right {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .findings-who {
    display: inline-flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 10px;
    min-width: 0;
  }
  .findings-agent-name {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .findings-summary {
    font-size: var(--fs-m);
    line-height: 1.6;
    color: var(--text);
    margin: 0 0 8px;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--border);
  }

  /* ── Collapsible panels ───────────────────────────────────────── */
  .collapsible {
    border-top: 1px solid var(--border);
    padding: 6px 0 2px;
  }
  .coll-trigger {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    color: var(--text-dim);
    font-size: var(--fs-s);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    cursor: pointer;
    padding: 2px 0;
    transition: color var(--dur-fast);
  }
  .coll-trigger:hover {
    color: var(--text);
  }
  .coll-arrow {
    display: inline-flex;
    align-items: center;
    color: var(--text-dim);
  }
  .coll-count {
    font-weight: 400;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  /* ── Lists ────────────────────────────────────────────────────── */
  .findings-list {
    list-style: disc;
    padding-inline-start: 20px;
    margin: 6px 0 6px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .findings-list li {
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text);
  }
  .risk-list li {
    color: var(--warning);
  }
  .mono-sm {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }

  /* ── Open questions ───────────────────────────────────────────── */
  .question-list li {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .q-text {
    font-size: var(--fs-s);
    color: var(--text);
    line-height: 1.4;
  }
  .q-cat {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-style: italic;
  }

  /* ── Suggested learnings ──────────────────────────────────────── */
  .sl-list {
    margin-top: 6px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .sl-item {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 8px 10px;
    background: color-mix(in srgb, var(--text-dim) 5%, transparent);
  }
  .sl-header {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 4px;
  }
  .sl-kind {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .sl-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .sl-body {
    font-size: var(--fs-s);
    line-height: 1.55;
    color: var(--text-dim);
    margin: 0;
  }

  /* ── Error message ────────────────────────────────────────────── */
  .error-msg {
    font-size: var(--fs-s);
    color: var(--danger);
    line-height: 1.5;
    margin: 4px 0 0;
    font-family: var(--font-mono);
  }


  /* ── Suggested learnings discoverability hint ────────────────── */
  .sl-hint {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
    margin: 6px 0 4px;
    padding: 6px 10px;
    border-radius: var(--radius-s);
    background: color-mix(in srgb, var(--text-dim) 8%, transparent);
    border: 1px solid var(--border);
  }
  .sl-hint-text {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.4;
    flex: 1;
    min-width: 0;
  }
  .sl-hint-btn {
    height: 22px;
    padding: 0 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-xs);
    font-weight: 600;
    cursor: pointer;
    white-space: nowrap;
    transition: background var(--dur-fast), border-color var(--dur-fast);
    flex-shrink: 0;
  }
  .sl-hint-btn:hover {
    background: var(--accent-soft);
    border-color: var(--accent);
  }
</style>
