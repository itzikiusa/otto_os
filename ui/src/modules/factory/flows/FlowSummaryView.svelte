<script lang="ts">
  // Flow Monitor › Summary & health: the final summary with its one main
  // action, Create pull request (the PR link once it exists), the
  // before/after comparison, the token breakdown with what the digest /
  // delta re-reviews / dedup saved, the heavy-lock state and machine health.
  // A Security Review run exports its report (SARIF / Markdown / JSON) from ⋯.
  import { downloadSecurityReport } from '../../../lib/api/security-review';
  import type { FlowPullRequest, FlowRunSnapshot, SecurityReportFormat } from '../../../lib/api/types';
  import { reportMarkdown } from '../../../lib/components/run/runFormat';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { toastError } from '../../../lib/toastError';
  import { openExternal } from '../../../lib/external';
  import Markdown from '../../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import { canEditIn } from '../factoryAccess';
  import FlowBadge from './FlowBadge.svelte';
  import FlowPrSheet from './FlowPrSheet.svelte';
  import { BET, TREND, writtenRepos, betLedger, betOutcome, comparisonTrend, compactNumber, durationLabel, reviewRoundLabel, reviewRounds, reviewStop, timesLabel } from './flowModel';
  let { snap }: { snap: FlowRunSnapshot } = $props();
  const run = $derived(snap.run);
  const m = $derived(run.metrics ?? {});
  const res = $derived(m.resources ?? null);
  // The PR this run opened: from the run, or the one just created here
  // until the live update lands.
  // Over several repositories: one per repository the run wrote to.
  let created = $state.raw<Record<string, FlowPullRequest>>({});
  /** The open sheet's repository (`''` = the run's one repository). */
  let sheet = $state<string | null>(null);
  const repos = $derived(writtenRepos(snap));
  const prFor = (repo: string): FlowPullRequest | null => run.pull_requests?.find((p) => (p.repo ?? '') === repo) ?? created[repo] ?? null;
  const pr = $derived(repos.length ? null : prFor(''));
  const finished = $derived(run.status === 'completed' && !run.config.read_only);
  const canEdit = $derived(canEditIn(run.workspace_id));
  const canPr = $derived(canEdit && finished && !repos.length && !pr);
  const rounds = $derived(reviewRounds(run));
  function exportMenu(e: MouseEvent): void {
    const item = (label: string, format: SecurityReportFormat): MenuItem => ({
      label,
      action: () => void downloadSecurityReport(run.id, format).catch((err) => toastError('Couldn’t export the report', err)),
    });
    ctxMenu.showAt(e.currentTarget as HTMLElement, [item('Export SARIF', 'sarif'), item('Export Markdown', 'markdown'), item('Export JSON', 'json')], { align: 'end' });
  }
  const stop = $derived(reviewStop(snap));
  const ledger = $derived(betLedger(snap));
  const kept = $derived(ledger.bets.filter((b) => b.bet.kept === true).length);
  const trends = $derived((run.comparison ?? []).map((c) => ({ c, t: comparisonTrend(c) })));
  const trendLine = $derived((['improved', 'unchanged', 'regressed'] as const).map((t) => `${trends.filter((x) => x.t === t).length} ${t}`).join(' · '));
  // What the run spent vs what the shared digest, dedup and delta re-reviews saved.
  const spent = $derived((m.tokens_in ?? 0) + (m.tokens_out ?? 0));
  const savedPct = $derived(m.tokens_saved_estimate ? Math.round((100 * m.tokens_saved_estimate) / (spent + m.tokens_saved_estimate)) : 0);
  const cachedPct = $derived(m.tokens_in ? Math.round((100 * (m.tokens_cached ?? 0)) / m.tokens_in) : 0);
  const efficiency = $derived(
    [savedPct && `${savedPct}% saved by the shared digest, finding dedup and delta-only re-reviews`, m.tokens_in ? `${cachedPct}% of input served from cache` : '']
      .filter(Boolean)
      .join(' · '),
  );
  /** `42` + `ms` → `42ms`; a value that already ends in its unit (`42ms`, `-20%`) stays. */
  const withUnit = (v: string | number, unit: string | null | undefined): string => {
    const t = String(v);
    return unit && !t.endsWith(unit) ? `${t}${unit}` : t;
  };
  const noSummary = $derived(
    run.status === 'failed' || run.status === 'cancelled' ? 'The run stopped before writing a summary.' : run.status === 'completed' ? 'This run finished without a written summary. Its report has the results.' : 'The final summary appears when the run finishes.',
  );
  const gauges = $derived(
    res
      ? [
          { label: 'CPU', value: res.cpu_load_pct, text: res.cpu_load_pct != null ? `${Math.round(res.cpu_load_pct)}%` : '—', high: 85 },
          { label: 'RAM', value: res.ram_used_pct, text: res.ram_used_pct != null ? `${Math.round(res.ram_used_pct)}%` : '—', high: run.config.max_ram_percent },
        ]
      : [],
  );
</script>

{#if sheet !== null}
  {@const repo = sheet}
  <FlowPrSheet
    runId={run.id}
    repo={repo || undefined}
    branch={run.branches?.find((b) => b.repo === repo)?.branch ?? run.branch ?? null}
    onclose={() => (sheet = null)}
    oncreated={(row) => {
      created = { ...created, [repo]: row };
      sheet = null;
    }}
  />
{/if}

<div class="fsv" data-testid="flow-summary">
  <section>
    <div class="fsv-head">
      <h4>Summary</h4>
      <span class="fsv-grow"></span>
      {#if canPr}
        <button class="btn primary small" onclick={() => (sheet = '')} data-testid="flow-create-pr">
          <Icon name="pr" size={13} /> Create pull request
        </button>
      {/if}
      {#if run.config.security}
        <button type="button" class="icon-btn" aria-label="Export security report" title="Export security report" aria-haspopup="menu" onclick={exportMenu} data-testid="flow-security-export">
          <Icon name="more" size={13} />
        </button>
      {/if}
    </div>
    {#if pr}
      <div class="fsv-pr" data-testid="flow-pr-link">
        <button class="fsv-pr-link" onclick={() => void openExternal(pr.url)} title={pr.url}>
          <Icon name="pr" size={13} /> <span>#{pr.number} {pr.title}</span> <Icon name="external" size={12} />
        </button>
        {#if !run.branch}
          <p class="fsv-dim">The run’s changes are still uncommitted in your checkout; <span class="mono">{pr.branch}</span> holds them.</p>
        {/if}
      </div>
    {/if}
    {#if repos.length}
      <ul class="fsv-repos" aria-label="Pull requests by repository" data-testid="flow-pr-repos">
        {#each repos as repo (repo)}
          {@const p = prFor(repo)}
          <li class="fsv-repo" data-testid="flow-pr-repo">
            <span class="mono fsv-repo-name" title={repo}>{repo}</span>
            {#if p}
              <button class="fsv-pr-link" onclick={() => void openExternal(p.url)} title={p.url}>
                <Icon name="pr" size={13} /> <span>#{p.number} {p.title}</span> <Icon name="external" size={12} />
              </button>
            {:else if finished && !canEdit}
              <span class="fsv-dim">No pull request yet</span>
            {:else if finished}
              <button class="btn small" onclick={() => (sheet = repo)} data-testid="flow-create-pr">
                <Icon name="pr" size={13} /> Create pull request
              </button>
            {:else}
              <span class="fsv-dim">Pull request once the run finishes</span>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if run.branch}
      <p class="fsv-dim" data-testid="flow-branch">
        The work is on the run’s branch <span class="mono">{run.branch}</span>{run.branch_notice ? `. ${run.branch_notice}` : ''}
      </p>
    {/if}
    {#if run.outcome}
      <p class="fsv-dim" data-testid="flow-outcome-next">
        {run.outcome.recoverable ? 'Parked — ' : ''}{run.outcome.next_action}
      </p>
    {/if}
    {#if run.summary_markdown}
      <Markdown md={reportMarkdown(run.summary_markdown)} small emoji={false} />
    {:else}
      <p class="fsv-dim" data-testid="flow-summary-empty">{noSummary}</p>
    {/if}
  </section>

  {#if rounds.length > 0 || stop}
    <section data-testid="flow-review-summary">
      <h4>Review</h4>
      {#if stop}<p class="fsv-dim" data-testid="flow-review-stop">{stop}</p>{/if}
      {#if rounds.length > 0}
        <ul class="fsv-rounds">
          {#each [...rounds].reverse() as r (r.round)}<li>{reviewRoundLabel(r)}</li>{/each}
        </ul>
        <p class="fsv-dim">Scores out of 10 are each reviewer’s own opinion.</p>
      {/if}
    </section>
  {/if}

  {#if trends.length > 0}
    <section>
      <h4>Before / after</h4>
      <p class="fsv-dim" data-testid="flow-comparison-trend">{trendLine}</p>
      <div class="fsv-scroll">
        <table class="fsv-table" data-testid="flow-comparison">
          <thead><tr><th scope="col">Metric</th><th scope="col">Baseline</th><th scope="col">After</th><th scope="col">Change</th></tr></thead>
          <tbody>
            {#each trends as { c, t }, i (`${i}:${c.metric}`)}
              <tr>
                <th scope="row">{c.metric}</th>
                <td>{withUnit(c.baseline, c.unit)}</td>
                <td>{withUnit(c.after, c.unit)}</td>
                <td class="fsv-change">{typeof c.delta === 'number' ? withUnit(c.delta, c.unit) : c.delta} <FlowBadge meta={TREND[t]} testid="flow-trend-{c.metric}" /></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    </section>
  {/if}

  {#if ledger.bets.length > 0}
    {@const m = ledger.metric}
    <section>
      <h4>Bets</h4>
      <p class="fsv-dim" data-testid="flow-ledger-result">
        {kept} of {ledger.bets.length} kept{m?.best != null ? ` · best ${m.best}${m.unit}` : ''}{timesLabel(m?.best, m) ? ` · ${timesLabel(m?.best, m)} the baseline` : ''}{m ? ` · target ${m.direction === 'lower' ? '≤' : '≥'} ${m.target}${m.unit}` : ''}
      </p>
      <div class="fsv-scroll">
        <table class="fsv-table" data-testid="flow-ledger">
          <thead><tr><th scope="col">Bet</th><th scope="col">Measured</th><th scope="col">Outcome</th></tr></thead>
          <tbody>
            {#each ledger.bets as { task, bet } (task.id)}
              <tr>
                <th scope="row" class="fsv-bet" title={bet.hypothesis}>{task.title}{#if bet.note}<span class="fsv-why">{bet.note}</span>{/if}</th>
                <td>{bet.measured != null ? `${bet.measured}${m?.unit ?? ''}` : '—'}{timesLabel(bet.measured, m) ? ` · ${timesLabel(bet.measured, m)}` : ''}</td>
                <td><FlowBadge meta={BET[betOutcome(bet.kept)]} /></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    </section>
  {/if}

  <section>
    <h4>Tokens</h4>
    <dl class="fsv-stats" data-testid="flow-tokens">
      <div><dt>In</dt><dd>{compactNumber(m.tokens_in)}</dd></div>
      <div><dt>Out</dt><dd>{compactNumber(m.tokens_out)}</dd></div>
      <div><dt>Cached</dt><dd>{compactNumber(m.tokens_cached)}</dd></div>
      <div class="ok"><dt>Saved (est.)</dt><dd>{compactNumber(m.tokens_saved_estimate)}</dd></div>
    </dl>
    {#if efficiency}<p class="fsv-dim" data-testid="flow-token-efficiency">{efficiency}</p>{/if}
    {#if run.config.max_total_tokens}<p class="fsv-dim">Budget used: {Math.round(m.budget_utilization_pct ?? 0)}% of {compactNumber(run.config.max_total_tokens)}</p>{/if}
  </section>

  <section>
    <h4>Heavy builds &amp; tests</h4>
    <p class="fsv-dim" data-testid="flow-heavy-lock">
      {m.heavy_lock_holder ? `Held by ${m.heavy_lock_holder}` : 'Lock free'}{m.heavy_lock_queue_depth ? ` · ${m.heavy_lock_queue_depth} waiting` : ''} · {durationLabel(m.lock_wait_secs)} waited in total · {durationLabel(m.active_secs)} worker time
    </p>
  </section>

  <section data-testid="thread-flow-health">
    <h4>Machine</h4>
    {#if res}
      <div class="fsv-gauges">
        <div class="fsv-gauge"><span>Free disk</span><span aria-hidden="true"></span><strong class:warn={res.free_disk_gb != null && res.free_disk_gb < run.config.min_free_disk_gb}>{res.free_disk_gb != null ? `${Math.round(res.free_disk_gb)} GB` : '—'}</strong></div>
        {#each gauges as g (g.label)}
          <div class="fsv-gauge">
            <span>{g.label}</span>
            <meter min="0" max="100" high={g.high} optimum="0" value={g.value ?? 0} aria-label="{g.label} {g.text}"></meter>
            <strong>{g.text}</strong>
          </div>
        {/each}
      </div>
      {#if res.warning}<p class="fsv-warn">{res.warning}</p>{/if}
    {:else}
      <p class="fsv-dim">No sample yet.</p>
    {/if}
  </section>
</div>

<style>
  .fsv {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .fsv-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-block-end: 6px;
  }
  .fsv-grow {
    flex: 1;
  }
  .fsv-head h4 {
    margin: 0;
  }
  .fsv-pr {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-block-end: 8px;
    padding: 8px 10px;
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .fsv-repos {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 0 0 8px;
    padding: 0;
    list-style: none;
  }
  .fsv-repo {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    padding: 6px 10px;
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .fsv-repo-name {
    flex: 1 1 8em;
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .fsv-pr-link {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    align-self: flex-start;
    max-inline-size: 100%;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .fsv-pr-link span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .fsv-pr-link:hover span {
    text-decoration: underline;
  }
  h4 {
    margin: 0 0 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .fsv-dim {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fsv-warn {
    margin: 6px 0 0;
    font-size: var(--fs-s);
    color: var(--warning);
  }
  .fsv-rounds {
    margin: 4px 0;
    padding-inline-start: 16px;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }
  .fsv-scroll {
    overflow-x: auto;
  }
  .fsv-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
  }
  .fsv-table th,
  .fsv-table td {
    padding: 4px 8px;
    border-block-end: 1px solid var(--border);
    text-align: start;
  }
  .fsv-table thead th {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 500;
  }
  .fsv-bet {
    font-weight: 400;
    overflow-wrap: anywhere;
  }
  .fsv-why {
    display: block;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fsv-change {
    white-space: nowrap;
  }
  .fsv-stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(80px, 1fr));
    gap: 6px;
    margin: 0;
  }
  .fsv-stats div {
    padding: 6px 8px;
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .fsv-stats dt {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fsv-stats dd {
    margin: 0;
    font-size: var(--fs-l);
    font-variant-numeric: tabular-nums;
  }
  .fsv-stats .ok dd {
    color: var(--success);
  }
  .fsv-gauges {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .fsv-gauge {
    display: grid;
    grid-template-columns: 80px 1fr 60px;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .fsv-gauge span {
    color: var(--text-dim);
  }
  .fsv-gauge strong {
    font-weight: 500;
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .fsv-gauge strong.warn {
    color: var(--warning);
  }
  .fsv-gauge meter {
    inline-size: 100%;
  }
</style>
