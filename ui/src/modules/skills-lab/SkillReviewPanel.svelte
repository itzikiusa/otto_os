<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  // Skills Lab → Review. A list of skill reviews + a detail pane that mirrors the
  // code-review UX: a deterministic static-analysis card, N visible embedded
  // agent terminals (SkillReviewAgents), and the summarizer's aggregated report.
  // Live-refreshes on the skill_review_updated bus, with a fallback poll while a
  // review is running.
  import { onDestroy } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import type { LibrarySkill, BundledSkillView, ProviderSkillInfo, SkillReview } from '../../lib/api/types';
  import { skillReviewApi } from '../../lib/api/skillReview';
  import { skillLabApi } from '../../lib/api/skillLab';
  import { skillReviewBus } from '../../lib/events.svelte';
  import type { Poller } from '../../lib/poll';
  import { liveQuery } from '../../lib/live';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import { skillsLabState } from '../../lib/stores/skillsLabState.svelte';
  import { untrack } from 'svelte';
  import SkillReviewAgents from './SkillReviewAgents.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { runStatus, type BadgeTone } from '../../lib/status';
  import { severityLabel } from '../../lib/labels';
  import { fmtLocalDateTime } from '../../lib/dateFmt';
  import Badge from '../../lib/components/Badge.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import { sourceLabel } from './skillGroups';

  interface Props {
    wsId: string;
    /** Optional skill to pre-select in the New Review form (from the Skills tab). */
    initialTarget?: { name: string; source: string } | null;
    onconsumed?: () => void;
    /** Open this existing review (a skill's Usage → Reviews card). */
    initialReview?: string | null;
    onreviewconsumed?: () => void;
  }
  let { wsId, initialTarget = null, onconsumed, initialReview = null, onreviewconsumed }: Props = $props();

  // `source` is "library" | "bundled" | a provider name (claude/codex/agy) — all
  // valid `skill_source` values the review engine resolves.
  type SkillOpt = { name: string; source: string; label: string };

  const initialReviewState = untrack(() => skillsLabState.reviewFor(wsId));
  let reviews = $state<SkillReview[]>(initialReviewState.reviews);
  // Inline list-load failure + Retry (instead of a toast over "No skill reviews yet").
  let listError = $state<string | null>(null);
  // First list load: don't flash "No skill reviews yet" before it lands.
  let listLoading = $state(!initialReviewState.loaded);
  let selected = $state<SkillReview | null>(initialReviewState.selected);
  let skillOpts = $state.raw<SkillOpt[]>([]);

  // New-review form.
  let fSkill = $state(initialReviewState.fSkill);
  let fMode = $state<'static' | 'agents'>(initialReviewState.fMode);
  // Reviewer providers from the live registry (built-ins + custom, e.g. grok).
  // Selection is a set of provider names; default to the first agent provider.
  let fProviders = $state<Set<string>>(new Set(initialReviewState.fProviders ?? [defaultAgentProvider()]));
  function toggleReviewer(p: string): void {
    const next = new Set(fProviders);
    if (next.has(p)) next.delete(p);
    else next.add(p);
    fProviders = next;
  }
  let fInstructions = $state(initialReviewState.fInstructions);
  const starting = $derived(skillsLabState.startingReview);
  /** Phone: the open review (or the New form) is pushed over the list. */
  let phoneOpen = $state(false);

  // Apply-fixes form.
  let fixProvider = $state(defaultAgentProvider());
  let fixInstructions = $state('');
  let fixTermOpen = $state(false);
  let applying = $state(false);

  const fixRunning = $derived(
    !!selected?.fix_agent && ['pending', 'running', 'waiting'].includes(selected.fix_agent.status),
  );
  // Keep the fallback poll alive while the fixer runs, not just the review.
  const activeReview = $derived(selected && (selected.status === 'running' || fixRunning));
  // The daemon falls back to static findings only when no summary exists.
  function hasFixes(review: SkillReview): boolean {
    return review.summary ? !!(review.summary.findings.length || review.summary.patch_plan.length) : !!review.static_report?.findings.length;
  }
  const canApply = $derived(!!selected && selected.status === 'done' && !fixRunning && hasFixes(selected));

  /** Skill sources that failed on the last load ("Library", "Bundled",
   *  "Provider") — named under the picker with Retry instead of a picker that
   *  silently lists fewer skills. */
  let skillsFailed = $state.raw<string[]>([]);
  let skillsLoading = $state(false);
  // A fulfilled empty list is different from a first-load failure.
  let inventory: { Library?: LibrarySkill[]; Bundled?: BundledSkillView[]; Provider?: ProviderSkillInfo[] } = {};
  let inventoryWorkspace = '';
  let inventorySeq = 0;
  let staleSources = $state.raw<string[]>([]);
  const firstFailures = $derived.by(() => { const stale = new Set(staleSources); return skillsFailed.filter(source => !stale.has(source)); });
  const reviewers = $derived(fProviders.size ? [...fProviders] : [defaultAgentProvider()]);
  async function loadSkills(): Promise<void> {
    const seq = ++inventorySeq;
    const workspace = wsId;
    if (inventoryWorkspace !== workspace) { inventoryWorkspace = workspace; inventory = {}; }
    skillsLoading = true;
    const [libR, bundledR, providerR] = await Promise.allSettled([
      skillLabApi.listLibrary(),
      skillLabApi.listBundled(),
      skillLabApi.listProvider(),
    ]);
    if (disposed || seq !== inventorySeq || workspace !== wsId) return;
    skillsLoading = false;
    if (libR.status === 'fulfilled') inventory.Library = libR.value;
    if (bundledR.status === 'fulfilled') inventory.Bundled = bundledR.value;
    if (providerR.status === 'fulfilled') inventory.Provider = providerR.value;
    const { Library: lib = [], Bundled: bundled = [], Provider: provider = [] } = inventory;
    skillsFailed = [
      libR.status === 'rejected' ? 'Library' : '',
      bundledR.status === 'rejected' ? 'Bundled' : '',
      providerR.status === 'rejected' ? 'Provider' : '',
    ].filter(Boolean);
    staleSources = skillsFailed.filter(source => Object.hasOwn(inventory, source));
    const opts: SkillOpt[] = [];
    for (const s of lib) opts.push({ name: s.name, source: 'library', label: `${s.name} · library` });
    const libNames = new Set(lib.map((s) => s.name));
    for (const b of bundled)
      if (!libNames.has(b.name)) opts.push({ name: b.name, source: 'bundled', label: `${b.name} · bundled` });
    for (const p of provider)
      opts.push({ name: p.name, source: p.provider, label: `${p.name} · ${p.provider}` });
    opts.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
    // Keep a pre-filled hand-off target the fresh list doesn't carry.
    const keep = skillOpts.filter((o) => `${o.source}:${o.name}` === fSkill && !opts.some((n) => n.source === o.source && n.name === o.name));
    skillOpts = [...keep, ...opts];
  }

  let listGeneration = 0;
  let disposed = false;
  onDestroy(() => { disposed = true; listGeneration++; detailGeneration++; });

  async function loadList(background = false): Promise<void> {
    const workspace = wsId;
    const generation = ++listGeneration;
    if (!wsId) { listLoading = false; return; }
    if (!background) listLoading = true;
    try {
      const next = await skillReviewApi.list(workspace);
      if (disposed || generation !== listGeneration || workspace !== wsId) return;
      reviews = next;
      listError = null;
    } catch (e) {
      if (!disposed && generation === listGeneration && workspace === wsId && (!background || reviews.length === 0)) {
        listError = loadErrorText(e);
      }
    } finally {
      if (!disposed && generation === listGeneration && workspace === wsId) listLoading = false;
    }
  }

  /** `quiet` for background refreshes (poll / bus): a transient failure there
   *  must not raise a toast every 2.5 s — the next tick retries. */
  let detailGeneration = 0;
  let selectionPending: number | null = null;
  let refreshPending: number | null = null;
  // UX #135: track pending review load and persistent load failure so stale
  // review A's Stop/Delete controls are never left actionable when opening B.
  let detailLoadingId = $state<string | null>(null);
  let detailError = $state<string | null>(null);
  let detailErrorId = $state<string | null>(null);
  async function openReview(id: string, quiet = false): Promise<void> {
    // A poll for the still-visible old review must not supersede a deliberate
    // selection. Coalesce background reads so a slow response can finish.
    if (quiet && (selected?.id !== id || selectionPending === detailGeneration || refreshPending === detailGeneration)) return;
    const generation = quiet ? detailGeneration : ++detailGeneration;
    if (quiet) refreshPending = generation;
    else {
      selectionPending = generation;
      detailLoadingId = id;
      detailError = null;
      detailErrorId = null;
      phoneOpen = true;
    }
    const workspace = wsId;
    try {
      const review = await skillReviewApi.get(id);
      if (generation === detailGeneration && workspace === wsId) {
        if (review.workspace_id !== workspace) throw new Error('This review belongs to another workspace.');
        if (selected?.id !== id) resetFixer();
        selected = review;
        if (!quiet) {
          detailLoadingId = detailError = detailErrorId = null;
        }
      }
    } catch (e) {
      if (generation === detailGeneration && workspace === wsId && !quiet) {
        detailLoadingId = null;
        detailError = loadErrorText(e);
        detailErrorId = id;
        selected = null;
        toastError('Couldn’t open the review', e);
      }
    } finally {
      if (quiet && refreshPending === generation) refreshPending = null;
      if (!quiet && selectionPending === generation) {
        selectionPending = null;
        if (detailLoadingId === id) detailLoadingId = null;
      }
    }
  }

  function resetFixer(): void {
    fixTermOpen = false;
    fixInstructions = '';
    fixProvider = defaultAgentProvider();
  }
  // Mutation replies supersede polls of the same review, never a later selection.
  function acceptUpdate(next: SkillReview): void {
    if (disposed || selected?.id !== next.id || next.workspace_id !== wsId || detailLoadingId) return;
    detailGeneration++;
    selected = next;
  }

  async function start(): Promise<void> {
    if (!fSkill || starting) return;
    const opt = skillOpts.find((o) => `${o.source}:${o.name}` === fSkill);
    if (!opt) return;
    const providers: string[] = [];
    if (fMode === 'agents') {
      providers.push(...fProviders);
      if (providers.length === 0) providers.push(defaultAgentProvider());
    }
    const workspace = wsId;
    const generation = detailGeneration;
    const rev = await skillsLabState.startReview(workspace, {
      skill_name: opt.name,
      skill_source: opt.source,
      providers,
      agent_mode: fMode,
      instructions: fInstructions.trim(),
    });
    if (!rev || disposed || workspace !== wsId || generation !== detailGeneration) return;
    resetFixer();
    selected = rev;
    detailLoadingId = null;
    detailError = null;
    detailErrorId = null;
    phoneOpen = true;
    await loadList();
  }

  async function applyFixes(): Promise<void> {
    if (!selected || applying || detailLoadingId || !hasFixes(selected)) return;
    const id = selected.id;
    const workspace = wsId;
    const generation = detailGeneration;
    applying = true;
    try {
      const updated = await skillReviewApi.apply(id, {
        provider: fixProvider,
        instructions: fixInstructions.trim(),
      });
      if (disposed || workspace !== wsId || generation !== detailGeneration || selected?.id !== id) return;
      acceptUpdate(updated);
      fixTermOpen = true;
      toasts.info('Fixer agent starting…');
    } catch (e) {
      toastError('Couldn’t start the fixer agent', e);
    } finally {
      applying = false;
    }
  }

  let cancelling = $state(false);
  let deleting = $state(false);

  async function cancelReview(): Promise<void> {
    const hasCancelling = typeof cancelling === 'boolean';
    if (!selected || (hasCancelling && cancelling)) return;
    const id = selected.id;
    const workspace = wsId;
    if (
      !(await confirmer.ask(`Stop the review of “${selected.skill_name}”? Agents still running are stopped and their partial findings are not summarized.`, {
        title: 'Stop review',
        confirmLabel: 'Stop review',
        danger: true,
      }))
    )
      return;
    if (disposed || workspace !== wsId || selected?.id !== id) return;
    if (hasCancelling) cancelling = true;
    try {
      const updated = await skillReviewApi.cancel(id);
      if (disposed || workspace !== wsId) return;
      // Another review may have been opened while the stop was in flight.
      acceptUpdate(updated);
      await loadList(true);
    } catch (e) {
      toastError('Couldn’t stop the review', e);
    } finally {
      if (hasCancelling) cancelling = false;
    }
  }

  async function deleteReview(rev: SkillReview): Promise<void> {
    if (deleting) return;
    const workspace = wsId;
    // Every other delete in Skills Lab / Evaluator confirms; this one used to
    // fire on a single click of a bare ✕.
    if (
      !(await confirmer.ask(
        `Delete the review of “${rev.skill_name}”? Its findings, agent transcripts and summary are removed. The skill itself is not touched.`,
        { title: 'Delete review', confirmLabel: 'Delete', danger: true },
      ))
    )
      return;
    if (disposed || workspace !== wsId) return;
    deleting = true;
    try {
      await skillReviewApi.remove(rev.id);
      if (disposed || workspace !== wsId) return;
      if (selected?.id === rev.id) {
        if (!detailLoadingId || detailLoadingId === rev.id) { detailGeneration++; detailLoadingId = null; }
        selected = null;
      }
      await loadList(true);
    } catch (e) {
      toastError('Couldn’t delete the review', e);
    } finally {
      deleting = false;
    }
  }

  function newReview(): void {
    detailGeneration++;
    selected = null;
    fSkill = '';
    detailLoadingId = null;
    detailError = null;
    detailErrorId = null;
    phoneOpen = true;
  }

  // --- live refresh -----------------------------------------------------------
  let lastTick = 0;
  $effect(() => {
    const t = skillReviewBus.tick;
    if (t === lastTick) return;
    lastTick = t;
    if (skillReviewBus.workspaceId && skillReviewBus.workspaceId !== wsId) return;
    // A review advanced — refresh the list in the background and, if it's the open one, the detail.
    void loadList(true);
    if (selected && skillReviewBus.reviewId === selected.id) void openReview(selected.id, true);
  });

  // Fallback poll while the open review is running (covers dropped sockets):
  // `skill_review_updated` (above) drives it while the event socket is up, so
  // this is a 15 s safety net then; 2.5 s only while the socket is down.
  let poll: Poller | null = null;
  $effect(() => {
    if (poll) { poll.stop(); poll = null; }
    if (activeReview && selected) {
      const id = selected.id;
      poll = liveQuery({ run: () => openReview(id, true), on: [], fallbackMs: 2500, safetyMs: 15_000, immediate: false });
    }
  });
  onDestroy(() => { detailGeneration++; if (poll) poll.stop(); });

  // Load on workspace change (restoring cached state on remount within the same workspace).
  let loadedWs: string | undefined;
  function switchWorkspace(workspace: string): void {
    const cached = skillsLabState.reviewFor(workspace);
    const generation = ++detailGeneration;
    const cold = !cached.loaded;
    loadedWs = workspace;
    detailLoadingId = detailError = detailErrorId = listError = null;
    phoneOpen = false;
    resetFixer();
    reviews = cached.reviews;
    selected = cached.selected;
    fSkill = cached.fSkill;
    fMode = cached.fMode;
    fProviders = new Set(cached.fProviders ?? [defaultAgentProvider()]);
    fInstructions = cached.fInstructions;
    listLoading = cold;
    void loadSkills();
    if (cached.selected) void openReview(cached.selected.id, true);
    void loadList(cached.loaded).then(() => {
      if (generation !== detailGeneration || !cold || disposed || wsId !== workspace) return;
      if (!selected && !fSkill && !fInstructions && reviews.length) void openReview(reviews[0].id);
    });
  }
  $effect(() => {
    const workspace = wsId;
    if (workspace !== loadedWs) untrack(() => switchWorkspace(workspace));
  });
  $effect(() => {
    if (!wsId || loadedWs !== wsId) return;
    skillsLabState.syncReview(wsId, {
      reviews,
      loaded: !listLoading && !listError,
      selected,
      fSkill,
      fMode,
      fProviders: new Set(fProviders),
      fInstructions,
    });
  });

  // Consume a cross-tab "review this skill" intent by pre-filling the form.
  let consumedTarget = '';
  $effect(() => {
    if (initialTarget && `${initialTarget.source}:${initialTarget.name}` !== consumedTarget) {
      detailGeneration++;
      consumedTarget = `${initialTarget.source}:${initialTarget.name}`;
      selected = null;
      phoneOpen = true;
      // Ensure the option exists even before the skill list loads.
      const key = `${initialTarget.source}:${initialTarget.name}`;
      if (!skillOpts.some((o) => `${o.source}:${o.name}` === key)) {
        skillOpts = [
          { name: initialTarget.name, source: initialTarget.source, label: `${initialTarget.name} · ${initialTarget.source}` },
          ...skillOpts,
        ];
      }
      fSkill = key;
      onconsumed?.();
    }
  });

  $effect(() => {
    if (!initialReview) return;
    const id = initialReview;
    onreviewconsumed?.();
    void openReview(id);
  });

  /** "spec_compliance" → "Spec compliance" (scorecard areas are snake_case ids). */
  function areaLabel(a: string): string {
    const t = a.replace(/_/g, ' ').trim();
    return t.charAt(0).toUpperCase() + t.slice(1);
  }

  function verdictClass(v: string): string {
    if (v === 'Ready') return 'verdict-ready';
    if (v === 'Ready with fixes') return 'verdict-fixes';
    return 'verdict-block';
  }
  // Review severity → the shared Badge tone + wording (lib/labels severityLabel).
  const SEV_TONE: Record<string, BadgeTone> = { critical: 'bad', high: 'bad', medium: 'warn', low: 'info' };
  function sevTone(sev: string): BadgeTone {
    return SEV_TONE[sev.toLowerCase()] ?? 'neutral';
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  const skillsFailedText = $derived(skillsFailed.join(', '));
  $effect(() => { if (skillsFailedText) announce(`${skillsFailedText} skills didn’t load. Retry to load them.`, { assertive: true }); });
  const selectedError = $derived(selected?.error ?? '');
  $effect(() => { if (selectedError) announce(selectedError, { assertive: true }); });
</script>

<div class="review-wrap" data-testid="skill-review">
<ListDetail module="skills-eval" pane="reviews" name="Reviews" open={phoneOpen} onback={() => (phoneOpen = false)} empty={!listLoading && !listError && reviews.length === 0}>
  {#snippet list()}
    <!-- The pane's + opens the New review form (the form's "Start review"
         is the view's primary). -->
    <ListPane
      count={reviews.length}
      primary={{ icon: 'plus', label: 'New review', onclick: newReview, testid: 'new-skill-review' }}
      loading={listLoading && reviews.length === 0}
      error={reviews.length === 0 ? listError : null}
      onretry={loadList}
      testid="reviews-list"
    >
      {#each reviews as r (r.id)}
        <div class="side-row two-line" class:selected={selected?.id === r.id}>
          <button type="button" class="side-row-main lr-item" class:active={selected?.id === r.id} data-side-row aria-current={selected?.id === r.id ? 'true' : undefined} onclick={() => openReview(r.id)}>
            <span class="side-row-text">
              <span class="lr-item-top">
                <span class="side-row-title lr-item-name" title={r.skill_name}>{r.skill_name}</span>
                <span class="rp-status-pill" data-status={r.status}><StatusBadge status={runStatus(r.status)} variant="text" /></span>
              </span>
              <span class="side-row-meta lr-item-meta">
                <span>{sourceLabel(r.skill_source)}{r.static_report ? ` · ${r.static_report.verdict}` : ''}</span>
                <span class="grow"></span>
                <span title={fmtLocalDateTime(r.created_at)}>{rel(r.created_at)}</span>
              </span>
            </span>
          </button>
        </div>
      {/each}
    </ListPane>
  {/snippet}

  <main class="lr-main">
    {#if detailError && detailErrorId}
      <LoadState
        what="this review"
        variant="page"
        error={detailError}
        empty
        onretry={() => detailErrorId && void openReview(detailErrorId)}
      />
    {:else if detailLoadingId && (!selected || detailLoadingId !== selected.id)}
      <LoadState what="this review" variant="page" loading empty />
    {:else if !selected}
      <!-- New review form -->
      <div class="lr-form card">
        <h3>New skill review</h3>
        <p class="lr-hint">
          Static analysis checks the skill locally. Choose review agents for a second opinion
          and a combined report. Their sessions appear here as they work.
        </p>
        <label class="lr-field">
          <span>Skill under review</span>
          <select class="input" bind:value={fSkill} data-testid="skill-review-select">
            <option value="" disabled>Pick a skill…</option>
            {#each skillOpts as o (o.source + ':' + o.name)}
              <option value={o.source + ':' + o.name}>{o.label}</option>
            {/each}
          </select>
        </label>
        {#if firstFailures.length}
          <LoadState what="{firstFailures.join(', ')} skills" variant="compact" empty loading={skillsLoading} error="Retry to check this inventory." onretry={() => void loadSkills()} />
        {/if}
        {#if staleSources.length}
          <LoadState what="{staleSources.join(', ')} skills" variant="compact" loading={skillsLoading} error="Inventory unavailable" onretry={() => void loadSkills()} />
        {/if}
        <fieldset class="lr-field">
          <legend>Mode</legend>
          <label class="lr-radio"><input type="radio" bind:group={fMode} value="static" /> Static analysis only (fast, no agents)</label>
          <label class="lr-radio"><input type="radio" bind:group={fMode} value="agents" /> Static + review agents + summarizer</label>
        </fieldset>
        {#if fMode === 'agents'}
          <fieldset class="lr-field">
            <legend>Reviewer agents</legend>
            {#each agentProviders() as p (p)}
              <label class="lr-check">
                <input type="checkbox" checked={fProviders.has(p)} onchange={() => toggleReviewer(p)} /> {harnessLabel(p)}
              </label>
            {/each}
          </fieldset>
        {/if}
        <label class="lr-field">
          <span>Additional instructions <span class="hint-inline">optional</span></span>
          <textarea dir="auto"
            class="grow input lr-textarea"
            style:--min-rows={3}
            bind:value={fInstructions}
            placeholder="Extra context for the reviewers — e.g. “check recent commits: they fix the previous review round”, known issues from earlier implementations…"
            data-testid="skill-review-instructions"
          ></textarea>
        </label>
        <div class="lr-actions">
          {#if fMode === 'static'}
            <span class="dim lr-cost">No agents · runs instantly</span>
          {:else if reviewers.length <= 3}
            <span class="dim lr-cost">{reviewers.join(', ')} + summarizer</span>
          {:else}
            <details class="dim lr-cost"><summary>{plural(reviewers.length, 'review agent')} + summarizer</summary>{reviewers.join(', ')}</details>
          {/if}
          <span class="grow"></span>
          <button class="btn primary" disabled={!fSkill || starting} title={!fSkill ? 'Pick a skill to review' : undefined} onclick={start} data-testid="start-skill-review">
            {starting ? 'Starting…' : 'Start review'}
          </button>
        </div>
      </div>
    {:else}
      <!-- Review detail -->
      <div class="lr-detail">
        <div class="lr-detail-head">
          <div>
            <h3>{selected.skill_name}</h3>
            <span class="chip lr-src">{sourceLabel(selected.skill_source)}</span>
            <span class="rp-status-pill" data-status={selected.status}><StatusBadge status={runStatus(selected.status)} /></span>
          </div>
          <div class="grow"></div>
          {#if selected.status === 'running'}
            <button class="btn small danger" disabled={cancelling || !!detailLoadingId} onclick={cancelReview}><Icon name="stop" size={12} /> {cancelling ? 'Stopping…' : 'Stop review…'}</button>
          {/if}
          <button class="icon-btn" disabled={deleting || !!detailLoadingId} onclick={() => selected && deleteReview(selected)} aria-label="Delete this review" title="Delete this review"><Icon name="trash" size={14} /></button>
        </div>

        {#if selected.error}
          <p class="lr-error"><Icon name="warning" size={12} /> {selected.error}</p>
        {/if}

        {#if selected.instructions}
          <p class="lr-instructions" title="Additional instructions this review ran with">
            <strong>Instructions:</strong> {selected.instructions}
          </p>
        {/if}

        <!-- Static analysis -->
        {#if selected.static_report}
          {@const sr = selected.static_report}
          <section class="card lr-static" data-testid="static-report">
            <div class="lr-verdict {verdictClass(sr.verdict)}">
              <strong>Static analysis</strong>
              <span class="lr-verdict-badge">{sr.verdict}</span>
              <span class="lr-avg">avg {sr.average_score.toFixed(1)}/5</span>
            </div>
            <table class="lr-score">
              <tbody>
                {#each sr.scorecard as row (row.area)}
                  <tr><td class="lr-area">{areaLabel(row.area)}</td><td class="lr-num">{row.score}/5</td><td class="lr-notes">{row.notes}</td></tr>
                {/each}
              </tbody>
            </table>
            {#if sr.findings.length > 0}
              <ul class="lr-findings">
                {#each sr.findings as f, i (i + f.code)}
                  <li class="rp-finding">
                    <Badge tone={sevTone(f.severity)} label={severityLabel(f.severity.toLowerCase())} />
                    <span class="mono rp-loc">{f.code}</span>
                    <span class="rp-finding-body"><strong>{f.title}</strong> — {f.fix}</span>
                  </li>
                {/each}
              </ul>
            {/if}
          </section>
        {/if}

        <!-- Live agents -->
        {#if selected.agents.length > 0}
          <section class="lr-agents-sec">
            <h4>Review agents</h4>
            <SkillReviewAgents review={selected} view={selected.status === 'running' ? 'running' : 'done'} onretried={acceptUpdate} />
          </section>
        {/if}

        <!-- Summarizer report -->
        {#if selected.summary}
          {@const sm = selected.summary}
          <section class="card lr-summary" data-testid="summary-report">
            <div class="lr-verdict {verdictClass(sm.verdict)}">
              <strong>Summary</strong>
              <span class="lr-verdict-badge">{sm.verdict}</span>
              <span class="lr-avg">avg {sm.average_score.toFixed(1)}/5</span>
            </div>
            {#if sm.patch_plan.length > 0}
              <h5>Patch plan</h5>
              <ol class="lr-plan">
                {#each sm.patch_plan as step, i (i)}<li>{step}</li>{/each}
              </ol>
            {/if}
            {#if sm.findings.length > 0}
              <h5>Findings ({sm.findings.length})</h5>
              <ul class="lr-findings">
                {#each sm.findings as f, i (i + f.code)}
                  <li class="rp-finding">
                    <Badge tone={sevTone(f.severity)} label={severityLabel(f.severity.toLowerCase())} />
                    <span class="mono rp-loc">{f.code}</span>
                    <span class="rp-finding-body"><strong>{f.title}</strong>{f.fix ? ` — ${f.fix}` : ''}</span>
                  </li>
                {/each}
              </ul>
            {/if}
          </section>
        {/if}

        <!-- Apply fixes with an agent -->
        {#if selected.status === 'done' && (canApply || selected.fix_agent)}
          <section class="card lr-fix" data-testid="apply-fixes">
            <h4>Apply fixes</h4>
            {#if selected.fix_agent}
              {@const fx = selected.fix_agent}
              <div class="lr-fix-row">
                <span class="lr-fix-name">Fixer</span>
                <span class="chip">{fx.provider}</span>
                <span class="grow"></span>
                {#if fx.session_id}
                  <button class="btn small ghost" aria-expanded={fixTermOpen} onclick={() => (fixTermOpen = !fixTermOpen)}>
                    {fixTermOpen ? 'Hide session' : 'Open session'}
                  </button>
                {/if}
                <span class="rp-status-pill" data-status={fx.status}><StatusBadge status={runStatus(fx.status)} /></span>
              </div>
              {#if fx.note}
                <p class="lr-fix-note">{fx.note}</p>
              {/if}
              {#if fx.status === 'waiting'}
                <p class="lr-fix-waiting"><Icon name="warning" size={12} /> The fixer looks blocked on input. <strong>Open session</strong> to respond.</p>
              {/if}
              {#if fx.session_id && fixTermOpen}
                <div class="lr-fix-term">
                  <LazyTerminal sessionId={fx.session_id} preferDom resumeOnOpen={false} />
                </div>
              {/if}
            {/if}
            {#if canApply}
              {#if selected.skill_source === 'bundled'}
                <p class="lr-hint">Bundled skills are read-only — install the skill to the library first, then review and apply fixes there.</p>
              {:else}
                <p class="lr-hint">
                  Send the findings and patch plan to an agent that edits the {sourceLabel(selected.skill_source)} copy of the skill directly on disk.
                </p>
                <div class="lr-fix-form">
                  <select class="input" bind:value={fixProvider} title="Fixer agent" aria-label="Fixer agent">
                    {#each agentProviders() as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
                  </select>
                  <input dir="auto"
                    type="text"
                    class="input lr-fix-input"
                    aria-label="Extra instructions for the fixer"
                    bind:value={fixInstructions}
                    placeholder="Extra instructions for the fixer (optional)…"
                  />
                  <button class="btn primary" disabled={applying} onclick={applyFixes} data-testid="apply-fixes-btn">
                    {applying ? 'Starting…' : selected.fix_agent ? 'Run again' : 'Apply fixes with agent'}
                  </button>
                </div>
              {/if}
            {/if}
          </section>
        {/if}
      </div>
    {/if}
  </main>
</ListDetail>
</div>

<style>
  .review-wrap { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .lr-error :global(svg) { color: var(--danger); vertical-align: -1px; }
  .lr-item-top { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .lr-item-name { flex: 1; }
  .lr-item-meta { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .lr-item-meta > span:first-child { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .lr-src { font-size: var(--fs-xs); }
  .lr-main { flex: 1; min-width: 0; overflow-y: auto; min-height: 0; padding: 16px 20px; }
  .lr-form { padding: 16px; max-width: 620px; display: flex; flex-direction: column; gap: 12px; }
  .lr-form h3 { margin: 0; font-size: var(--fs-l); font-weight: 600; }
  .lr-actions { display: flex; align-items: center; gap: 8px; padding-top: 4px; }
  .lr-cost { font-size: var(--fs-xs); }
  .hint-inline { font-weight: 400; font-size: var(--fs-xs); }
  .hint-inline::before { content: '· '; }
  .lr-hint { font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5; margin: 0; }
  .lr-field { display: flex; flex-direction: column; gap: 6px; border: none; margin: 0; padding: 0; }
  .lr-field > span, .lr-field > legend { font-size: var(--fs-s); font-weight: 500; color: var(--text-dim); padding: 0; }
  .lr-radio, .lr-check { display: flex; align-items: center; gap: 6px; font-size: var(--fs-s); }
  .lr-textarea { resize: vertical; }
  .lr-instructions {
    margin: 0; font-size: var(--fs-s); color: var(--text-dim); line-height: 1.5;
    border-inline-start: 2px solid var(--border); padding: 2px 10px;
  }

  .lr-fix { padding: 12px 14px; display: flex; flex-direction: column; gap: 8px; }
  .lr-fix h4 { margin: 0; }
  .lr-fix-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .lr-fix-name { font-size: var(--fs-s); font-weight: 600; }
  .lr-fix-note { margin: 0; font-size: var(--fs-xs); color: var(--text-dim); line-height: 1.4; }
  .lr-fix-waiting { margin: 0; font-size: var(--fs-xs); line-height: 1.45; color: var(--warning); }
  .lr-fix-term {
    height: min(360px, 65vh); border: 1px solid var(--border);
    border-radius: var(--radius-m); overflow: hidden; overscroll-behavior: contain; background: var(--term-bg);
  }
  .lr-fix-form { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .lr-fix-form select { width: auto; }
  .lr-fix-input { flex: 1; min-width: 180px; }

  .lr-detail { display: flex; flex-direction: column; gap: 12px; }
  .lr-detail-head { display: flex; align-items: center; gap: 8px; }
  .lr-detail-head > div:first-child { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; min-width: 0; }
  .lr-detail-head h3 { margin: 0; font-size: var(--fs-l); font-weight: 600; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .lr-error { color: var(--danger); font-size: var(--fs-s); }
  .grow:not(textarea) { flex: 1; }

  .lr-static, .lr-summary { padding: 12px 14px; }
  .lr-verdict { display: flex; align-items: center; gap: 10px; margin-bottom: 8px; }
  .lr-verdict-badge { font-size: var(--fs-xs); font-weight: 500; padding: 2px 8px; border-radius: 999px; }
  .verdict-ready .lr-verdict-badge { background: var(--success-soft); color: var(--success); }
  .verdict-fixes .lr-verdict-badge { background: var(--warning-soft); color: var(--warning); }
  .verdict-block .lr-verdict-badge { background: var(--danger-soft); color: var(--danger); }
  .lr-avg { font-size: var(--fs-xs); color: var(--text-dim); }
  .lr-score { width: 100%; border-collapse: collapse; font-size: var(--fs-xs); }
  .lr-score td { padding: 2px 6px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .lr-area { font-weight: 600; white-space: nowrap; }
  .lr-num { text-align: end; white-space: nowrap; color: var(--text-dim); }
  .lr-notes { color: var(--text-dim); }
  .lr-findings { list-style: none; margin: 10px 0 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .lr-agents-sec h4, .lr-summary h5 { margin: 8px 0 4px; }
  .lr-plan { margin-block: 4px 8px; margin-inline: 18px 0; font-size: var(--fs-s); line-height: 1.5; }

  .rp-status-pill { display: inline-flex; align-items: center; }
  .rp-finding { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: baseline; gap: 6px; font-size: var(--fs-xs); line-height: 1.4; }
  .rp-finding-body { grid-column: 1 / -1; min-width: 0; overflow-wrap: anywhere; }
  .rp-loc { font-size: var(--fs-xs); color: var(--text-dim); overflow-wrap: anywhere; }
  .mono { font-family: var(--font-mono); }

  @media (max-width: 640px) {
    .lr-main { padding: 12px 14px; }
  }
</style>
