<script module lang="ts">
  import { getCollator, getDateTimeFormat } from '../../lib/intlCache';
  const SKILL_COLLATOR = getCollator();
  const SKILL_DATE_FMT = getDateTimeFormat();
  const SKILL_FULL_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });
  const fmtSkillDate = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? '' : SKILL_DATE_FMT.format(d); };
  const fmtSkillFull = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? '' : SKILL_FULL_FMT.format(d); };
</script>

<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  // Skills Lab → Skills → Evals / Usage for one skill, from data Otto already
  // keeps (no new API):
  //   Evals — Skills Evaluator runs whose source skill is this one: the latest
  //           score, a score trend, and the run list. "New evaluation" goes to
  //           the Evaluator tab (its form picks the skill).
  //   Usage — where the skill is installed (each copy), what Otto feature
  //           loads it (by category), and Otto's own activity on it in this
  //           workspace (reviews, evaluations, golden tasks). Otto doesn't
  //           record when an agent invokes a skill mid-session, and says so.
  import { onDestroy } from 'svelte';
  import type { GoldenTask, SkillEvalSummary, SkillReview } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';
  import { keepIfSame } from '../../lib/quietRead';
  import { cueSource } from '../../lib/liveCues';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { skillsEvalApi } from '../../lib/api/skillsEval';
  import { skillReviewApi } from '../../lib/api/skillReview';
  import { rel } from '../../lib/stores/now.svelte';
  import { runStatus } from '../../lib/status';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import Sparkline from '../../lib/components/Sparkline.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import { sha256Hex } from './sha256';
  import { sourceLabel, type SkillGroup } from './skillGroups';

  interface Props {
    group: SkillGroup;
    savedBody: string | null;
    view: 'evals' | 'usage';
    wsId: string;
    onevaluate: () => void;
    onreview: () => void;
    /** Open one evaluation run in the Evaluator. */
    onopenrun?: (id: string) => void;
    /** Open one existing review in the Review tab. */
    onopenreview?: (id: string) => void;
    /** Switch the detail pane to another tab (Usage → Evals). */
    onview?: (v: 'evals' | 'usage') => void;
  }
  let { group, savedBody, view, wsId, onevaluate, onreview, onopenrun, onopenreview, onview }: Props = $props();
  const driftedSet = $derived(new Set(group.driftedSources));

  // This skill's runs only, as summary rows (was: every run of the workspace
  // with every iteration, filtered here).
  let evals = $state.raw<SkillEvalSummary[] | null>(null);
  let evalsError = $state<string | null>(null);
  let evalsFor = '';
  let evalsSeq = 0;
  // Runs, reviews and golden tasks changed anywhere: re-read all three. What is
  // shown stays until the new rows are here.
  useResourceSync({
    kinds: ['golden_task'],
    source: cueSource({ skill_eval_updated: 'golden_task', skill_review_updated: 'golden_task' }),
    workspaceId: () => wsId,
    debounceMs: 1_000,
    maxWaitMs: 5_000,
    refetch: () => Promise.all([load(wsId, true), loadEvals(wsId, group.name, true)]),
  });

  async function loadEvals(ws: string, skill: string, quiet = false): Promise<void> {
    const my = ++evalsSeq;
    if (!quiet) { evals = null; evalsError = null; }
    try {
      const page = await skillsEvalApi.listSummaries(ws, { skill, limit: 500 });
      if (my !== evalsSeq) return;
      evals = keepIfSame(evals, page.items);
      evalsError = null;
    } catch (e) {
      if (my !== evalsSeq || (quiet && evals?.length)) return;
      evals = [];
      evalsError = loadErrorText(e);
    }
  }
  $effect(() => {
    const key = `${wsId}\u0000${group.name}`;
    if (!wsId || evalsFor === key) return;
    evalsFor = key;
    void loadEvals(wsId, group.name);
  });
  let reviews = $state<SkillReview[] | null>(null);
  let golden = $state<GoldenTask[] | null>(null);
  let loadedFor = '';
  let loadSeq = 0;
  let disposed = false;
  onDestroy(() => { disposed = true; ++evalsSeq; ++loadSeq; });

  let wsError = $state<string | null>(null);
  async function load(ws: string, quiet = false): Promise<void> {
    const seq = ++loadSeq;
    if (!quiet) { wsError = null; reviews = golden = null; }
    const [r, g] = await Promise.allSettled([
      skillReviewApi.list(ws),
      skillsEvalApi.listGolden(ws),
    ]);
    if (disposed || seq !== loadSeq) return;
    reviews = r.status === 'fulfilled' ? keepIfSame(reviews, r.value) : (reviews ?? []);
    golden = g.status === 'fulfilled' ? keepIfSame(golden, g.value) : (golden ?? []);
    // Any failed source is an error, not a zero: "Not evaluated yet" over a
    // failed load would be a lie.
    const failed = [r, g].find((x) => x.status === 'rejected') as PromiseRejectedResult | undefined;
    if (!failed) wsError = null;
    else if (!quiet) wsError = loadErrorText(failed.reason);
  }
  const error = $derived(evalsError ?? wsError);
  $effect(() => {
    if (!wsId || loadedFor === wsId) return;
    loadedFor = wsId;
    void load(wsId);
  });

  const myEvals = $derived((evals ?? []).filter((x) => x.source_skill === group.name || x.dim_skill === group.name));
  const myReviews = $derived((reviews ?? []).filter((x) => x.skill_name === group.name));
  const myGolden = $derived((golden ?? []).filter((x) => x.skill === group.name));

  function scoreOf(e: SkillEvalSummary): number | null {
    const s = e.composite_score ?? e.best_score;
    return s == null || !Number.isFinite(s) ? null : s;
  }
  // Oldest → newest for the trend.
  const chrono = $derived([...myEvals].sort((a, b) => SKILL_COLLATOR.compare(a.created_at, b.created_at)));
  const chronoDesc = $derived([...chrono].reverse());
  const evalStats = $derived.by(() => {
    let pass = 0, fail = 0, scored = 0;
    for (let i = 0; i < chrono.length; i++) {
      const e = chrono[i];
      if (e.status === 'done') pass++;
      else if (e.status === 'error') fail++;
      if (scoreOf(e) != null) scored++;
    }
    return { pass, fail, scored };
  });
  const latest = $derived(chrono.at(-1) ?? null);
  let evaluatedHash = $state<string | null>(null);
  let checkingVersion = $state(false);
  $effect(() => {
    const id = latest?.id;
    evaluatedHash = null;
    checkingVersion = false;
    if (!id || view !== 'evals') return;
    let stale = false;
    checkingVersion = true;
    // The summary deliberately omits skill bodies. Fetch only the most recent
    // run, and compare its original input rather than an improved iteration.
    void skillsEvalApi.get(id).then(run => {
      if (stale) return;
      let first = run.iterations[0];
      for (let i = 1; i < run.iterations.length; i++) {
        if (run.iterations[i].iter < first.iter) first = run.iterations[i];
      }
      if (first?.skill_before) evaluatedHash = sha256Hex(first.skill_before);
    }).catch(() => {}).finally(() => { if (!stale) checkingVersion = false; });
    return () => { stale = true; };
  });
  const versionMatches = $derived(savedBody != null && evaluatedHash === sha256Hex(savedBody));
  const latestScore = $derived(latest ? scoreOf(latest) : null);
  const passCount = $derived(evalStats.pass);
  const failCount = $derived(evalStats.fail);

  // The shared run vocabulary (lib/status.ts). A `done` run finished — it
  // didn't necessarily *pass* (a 20/100 run is still `done`), so it must not
  // read "Passed".
  function fmtScore(v: number): string {
    return `${Math.round(v)}`;
  }

  const lastActivity = $derived.by(() => {
    const ts = [
      ...myEvals.map((e) => e.created_at),
      ...myReviews.map((r) => r.updated_at || r.created_at),
      ...myGolden.map((g) => g.updated_at || g.created_at),
    ].filter(Boolean);
    return ts.length ? ts.sort().at(-1)! : null;
  });

  /** What in Otto loads a skill of this category. */
  const loadedBy = $derived.by(() => {
    switch (group.category) {
      case 'review':
        return 'Offered as a lens in Code Review and PR review workflows.';
      case 'product':
        return 'Used by Product analysis (story refinement, plans).';
      case 'insights':
        return 'Runs the Insights reports.';
      default:
        return 'Materialized into agent sessions from the library; agents load it by name when it fits the task.';
    }
  });

  function location(source: string): string {
    switch (source) {
      case 'library':
        return 'Otto library · <data dir>/library/skills/' + group.name;
      case 'bundled':
        return 'Compiled into Otto (read-only catalog)';
      case 'claude':
        return '~/.claude/skills/' + group.name;
      case 'codex':
        return '~/.codex/skills/' + group.name;
      case 'agy':
        return '~/.gemini/skills/' + group.name;
      case 'muse':
        return '~/.config/muse/skills/' + group.name;
      default:
        return `~/.${source}/skills/${group.name}`;
    }
  }
</script>

{#if error}
  <LoadState what="activity for this skill" {error} empty onretry={() => { void load(wsId); void loadEvals(wsId, group.name); }} />
{:else if !wsId}
  <EmptyState title="No workspace selected" body="Evaluations and reviews belong to a workspace. Pick one in the sidebar to see this skill’s activity." icon="folder" />
{:else if evals == null || (view === 'usage' && (reviews == null || golden == null))}
  <LoadState what="activity for {group.name}" loading empty rows={3} />
{:else if view === 'evals'}
  {#if myEvals.length === 0}
    <EmptyState
      icon="target"
      title="Not evaluated yet"
      body="The Evaluator runs this skill on a real task, scores the result and suggests improvements — so you know a change helped before you ship it."
      actionLabel="New evaluation"
      actionIcon="play"
      onaction={onevaluate}
    />
  {:else}
    <div class="stats">
      <div class="card stat">
        <div class="stat-label">Latest score</div>
        <div class="stat-sub">
          {#if checkingVersion}Checking version…
          {:else if evaluatedHash && savedBody != null}
            Input {evaluatedHash.slice(0, 8)} · {versionMatches ? 'Matches saved file' : 'Different from saved file'}
          {:else}Input version unavailable{/if}
        </div>
        <div class="stat-value">{latestScore != null ? fmtScore(latestScore) : '—'}<span class="dim unit">{latestScore != null ? ' / 100' : ''}</span></div>
        {#if evalStats.scored >= 2}
          <Sparkline values={chrono.map(scoreOf)} labels={chrono.map((e) => fmtSkillDate(e.created_at))} name="Evaluation score" format={fmtScore} width={140} height={26} />
        {/if}
      </div>
      <div class="card stat">
        <div class="stat-label">Runs</div>
        <div class="stat-value">{myEvals.length}</div>
        <div class="stat-sub"><span class="ok-text">{passCount} completed</span>{#if failCount}{' '}· <span class="bad-text">{failCount} failed</span>{/if}</div>
      </div>
      <div class="card stat">
        <div class="stat-label">Last run</div>
        <div class="stat-value small" title={latest ? fmtSkillFull(latest.created_at) : ''}>{latest ? rel(latest.created_at) : '—'}</div>
        {#if latest}<div class="stat-sub"><StatusBadge status={runStatus(latest.status)} /></div>{/if}
      </div>
    </div>
    <div class="list-head">
      <h3 class="section-title">Runs</h3>
      <button class="btn small" onclick={onevaluate}><Icon name="play" size={12} /> New evaluation</button>
    </div>
    <ul class="rows">
      {#each chronoDesc as e (e.id)}
        <li>
          <button class="rowi run-row" onclick={() => onopenrun?.(e.id)} title="Open this run in the Evaluator" disabled={!onopenrun}>
            <StatusBadge status={runStatus(e.status)} variant="text" />
            <span class="grow ellipsis" title={e.task}>{e.task || e.summary || 'Evaluation'}</span>
            <span class="dim mono">{e.impl_cli}</span>
            <span class="score">{scoreOf(e) != null ? fmtScore(scoreOf(e)!) : '—'}</span>
            <span class="dim when" title={fmtSkillFull(e.created_at)}>{rel(e.created_at)}</span>
            <Icon name="chevronRight" size={12} />
          </button>
        </li>
      {/each}
    </ul>
  {/if}
{:else}
  <section class="block">
    <h3 class="section-title">Installed in</h3>
    <ul class="rows">
      {#each group.variants as v (v.source)}
        <li class="rowi">
          <span class="src-icon">
            {#if v.source === 'library'}<Icon name="book" size={14} />{:else if v.source === 'bundled'}<Icon name="box" size={14} />{:else}<ProviderIcon provider={v.source} size={14} />{/if}
          </span>
          <span class="src-name">{sourceLabel(v.source)}</span>
          <span class="grow dim mono ellipsis" dir="ltr" title={location(v.source)}>{location(v.source)}</span>
          {#if driftedSet.has(v.source)}<Badge tone="warn" label="Drifted" />{/if}
          {#if v.source === 'bundled'}
            <span class="chip">v{v.bundledVersion}{v.bundledState === 'not_installed' ? ' · not installed' : ''}</span>
          {/if}
        </li>
      {/each}
    </ul>
  </section>
  <section class="block">
    <h3 class="section-title">Loaded by</h3>
    <p class="para">{loadedBy}</p>
  </section>
  <section class="block">
    <div class="list-head">
      <h3 class="section-title">Otto activity in this workspace</h3>
      {#if lastActivity}<span class="dim" title={formatDateTime(lastActivity)}>Last {rel(lastActivity)}</span>{/if}
    </div>
    <div class="stats">
      <button
        class="card stat link"
        onclick={() => (myReviews[0] && onopenreview ? onopenreview(myReviews[0].id) : onreview())}
        title={myReviews[0] ? 'Open the latest review' : 'Start a review of this skill'}
      >
        <div class="stat-label">Reviews</div>
        <div class="stat-value">{myReviews.length}</div>
        <div class="stat-sub dim">{myReviews[0] ? `Latest: ${myReviews[0].static_report?.verdict ?? myReviews[0].status}` : 'Run a multi-agent review'}</div>
      </button>
      <button
        class="card stat link"
        onclick={() => (myEvals.length > 0 && onview ? onview('evals') : onevaluate())}
        title={myEvals.length > 0 ? 'See its evaluation runs' : 'Evaluate this skill on a real task'}
      >
        <div class="stat-label">Evaluations</div>
        <div class="stat-value">{myEvals.length}</div>
        <div class="stat-sub dim">{latest ? `Last ${rel(latest.created_at)}` : 'Score it on a real task'}</div>
      </button>
      <div class="card stat">
        <div class="stat-label">Golden tasks</div>
        <div class="stat-value">{myGolden.length}</div>
        <div class="stat-sub dim">{myGolden.length ? 'Regression cases pinned to it' : 'None pinned to this skill'}</div>
      </div>
    </div>
    <p class="dim note"><Icon name="info" size={12} /> Otto doesn’t record when an agent loads a skill during a session, so there’s no "last used by an agent" yet — these counts are Otto’s own reviews and evaluations of it.</p>
  </section>
{/if}

<style>
  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(180px, 1fr));
    gap: 8px;
    margin-bottom: 16px;
  }
  .stat {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px 12px;
    min-width: 0;
    text-align: start;
    color: var(--text);
    font: inherit;
  }
  .stat.link {
    cursor: pointer;
  }
  .stat.link:hover {
    background: var(--hover);
  }
  .stat-label {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .stat-value {
    font-size: var(--fs-xl);
    font-weight: 600;
  }
  .stat-value.small {
    font-size: var(--fs-l);
  }
  .unit {
    font-size: var(--fs-s);
    font-weight: 400;
  }
  .stat-sub {
    font-size: var(--fs-s);
  }
  .ok-text {
    color: var(--success);
  }
  .bad-text {
    color: var(--danger);
  }
  .list-head {
    display: flex;
    align-items: center;
    gap: 10px;
    justify-content: space-between;
    margin-bottom: 8px;
  }
  .list-head .section-title {
    margin: 0;
  }
  .block {
    margin-bottom: 20px;
  }
  .block > .section-title {
    margin: 0 0 8px;
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .rowi {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 34px;
    padding: 4px 12px;
    font-size: var(--fs-s);
    min-width: 0;
  }
  .rowi + .rowi,
  .rows > li + li {
    border-top: 1px solid var(--border);
  }
  .run-row {
    width: 100%;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .run-row:hover:not(:disabled) {
    background: var(--hover);
  }
  .run-row:disabled {
    cursor: default;
  }
  .run-row > :global(svg) {
    color: var(--text-dim);
    flex: none;
  }
  .src-icon {
    display: inline-flex;
    color: var(--text-dim);
  }
  .src-name {
    font-weight: 500;
    min-width: 80px;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .score {
    font-variant-numeric: tabular-nums;
    font-weight: 600;
    min-width: 28px;
    text-align: end;
  }
  .when {
    min-width: 56px;
    text-align: end;
  }
  .para {
    margin: 0;
    font-size: var(--fs-m);
  }
  .note {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    font-size: var(--fs-s);
    margin: 0;
    line-height: 1.45;
  }
  .note :global(svg) {
    margin-top: 2px;
    flex: none;
  }
  @media (max-width: 640px) {
    .rowi .mono {
      display: none;
    }
  }
</style>
