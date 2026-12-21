<script lang="ts">
  // Flow Monitor › Review & findings: every review agent — and any other agent
  // that reported or fixed a finding — with its live state and thread, then the
  // findings: filter by severity, lens and status; open one for its claim,
  // evidence and verdict, its file, and the reviewer's / fixer's thread. A
  // Security Review adds the triage verdict (filter + badge) and the redacted
  // requests a finding cites as evidence.
  import { getSecurityRequest } from '../../../lib/api/security-review';
  import type { FlowRunSnapshot, SecurityRequestRecord, ThreadFlowFinding } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { activatePathLink } from '../../../lib/pathLinks/open';
  import FlowAgentCard from './FlowAgentCard.svelte';
  import FlowBadge from './FlowBadge.svelte';
  import FlowFindingsInsights from './FlowFindingsInsights.svelte';
  import FlowThreadLink from './FlowThreadLink.svelte';
  import { FINDING_STATUS, SEVERITY, findingMeta, isVerifierAgent, reviewRoundLabel, reviewRounds, severityMeta, type ReviewRound } from './flowModel';
  import { VERDICT } from './securityReview';

  let { snap }: { snap: FlowRunSnapshot } = $props();
  const REVIEW_ROLES = new Set(['task_reviewer', 'lens_reviewer', 'skeptic', 'fixer', 'plan_reviewer']);
  const SEV_ORDER: Record<string, number> = { blocker: 0, major: 1, minor: 2, note: 3 };

  let sev = $state('');
  let search = $state('');
  const term = $derived(search.trim().toLowerCase());
  let lens = $state('');
  let status = $state('');
  let verdict = $state('');
  /** Request evidence by id: the record, or the reason it couldn't load. */
  let requests = $state.raw<Record<string, SecurityRequestRecord | string>>({});
  let requestsRunId = '';
  let requestsGen = 0;
  const requestsInFlight = new Set<string>();

  $effect(() => {
    const rid = snap.run.id;
    if (rid === requestsRunId) return;
    requestsRunId = rid;
    requestsGen++;
    requestsInFlight.clear();
    requests = {};
  });

  async function loadRequest(id: string): Promise<void> {
    const runId = snap.run.id;
    const gen = requestsGen;
    const flightKey = `${runId}\0${id}`;
    if (requests[id] && typeof requests[id] !== 'string') return;
    if (requestsInFlight.has(flightKey)) return;
    requestsInFlight.add(flightKey);
    try {
      const rec = await getSecurityRequest(runId, id);
      if (gen !== requestsGen || snap.run.id !== runId) return;
      requests = { ...requests, [id]: rec };
    } catch (e) {
      if (gen !== requestsGen || snap.run.id !== runId) return;
      requests = { ...requests, [id]: loadErrorText(e) };
    } finally {
      requestsInFlight.delete(flightKey);
    }
  }
  const triaged = $derived(snap.findings.some((f) => f.verdict));
  const verdictCount = (v: string): number => snap.findings.filter((f) => f.verdict === v).length;
  const findingSessions = $derived(new Set(snap.findings.flatMap((f) => [f.reviewer_session_id, f.fixer_session_id]).filter(Boolean)));
  const agents = $derived(snap.agents.filter((a) => (REVIEW_ROLES.has(a.role) && !isVerifierAgent(a)) || (a.session_id && findingSessions.has(a.session_id))));
  const rounds = $derived(reviewRounds(snap.run));
  const notes = (r: ReviewRound): string => r.scores.map((s) => `${s.lens}: ${s.note || 'no note'}`).join('\n');
  const lenses = $derived([...new Set(snap.findings.map((f) => f.lens))].sort());
  const byId = $derived(new Map(snap.findings.map((f) => [f.id, f])));
  const count = (key: 'severity' | 'status', v: string): number => snap.findings.filter((f) => f[key] === v).length;
  const findings = $derived(
    snap.findings
      .filter((f) => !term || [f.title, f.claim, f.evidence, f.verifier_note, f.symbol,
        f.file_path + (f.line_start ? ':' + f.line_start : '')].some((v) => v?.toLowerCase().includes(term)))
      .filter((f) => (!sev || f.severity === sev) && (!lens || f.lens === lens) && (!status || f.status === status) && (!verdict || f.verdict === verdict))
      .sort((a, b) => (SEV_ORDER[a.severity] ?? 9) - (SEV_ORDER[b.severity] ?? 9) || b.round - a.round),
  );

  /** A finding's file, resolved against the flow's checkout (its worktree when the reviewer's thread knows it). */
  function openFile(f: ThreadFlowFinding): void {
    void activatePathLink({ path: f.file_path, line: f.line_start ?? undefined }, { sessionId: f.reviewer_session_id ?? snap.run.root_session_id, cwd: snap.run.cwd, workspaceId: snap.run.workspace_id });
  }
</script>

{#if rounds.length > 0}
  {@const [latest, ...earlier] = rounds}
  <div class="ffv-score" data-testid="flow-review-score">
    {#if earlier.length > 0}
      <details>
        <summary title={notes(latest)}>{reviewRoundLabel(latest)}</summary>
        <ul>
          {#each earlier as r (r.round)}<li title={notes(r)}>{reviewRoundLabel(r)}</li>{/each}
        </ul>
      </details>
    {:else}
      <p title={notes(latest)}>{reviewRoundLabel(latest)}</p>
    {/if}
    <p class="ffv-dim">Each reviewer’s own score out of 10; review stops on confirmed findings, not on scores.</p>
  </div>
{/if}

{#if agents.length > 0}
  <details class="ffv-people">
    <summary>Review turns · {agents.length}</summary>
    <ul class="ffv-agents" aria-label="Review agents" data-testid="flow-review-agents">
      {#each agents as a (a.id)}<FlowAgentCard {a} />{/each}
    </ul>
  </details>
{/if}

{#if snap.findings.length === 0}
  <EmptyState icon="search" title="No findings yet" body="Reviewers post findings here; a skeptic verifies each before anything is fixed." />
{:else}
  <FlowFindingsInsights {snap} />
  <div class="ffv-filters">
    <input type="search" dir="auto" class="input ffv-search" aria-label="Search findings" placeholder="Find a claim, file or verdict" bind:value={search} />
    <select class="input" aria-label="Severity" bind:value={sev} data-testid="flow-findings-severity">
      <option value="">All severities</option>
      {#each Object.entries(SEVERITY) as [k, m] (k)}<option value={k}>{m.label} ({count('severity', k)})</option>{/each}
    </select>
    <select class="input" aria-label="Lens" bind:value={lens}>
      <option value="">All lenses</option>
      {#each lenses as l (l)}<option value={l}>{l}</option>{/each}
    </select>
    <select class="input" aria-label="Status" bind:value={status} data-testid="flow-findings-status">
      <option value="">All statuses</option>
      {#each Object.entries(FINDING_STATUS) as [k, m] (k)}<option value={k}>{m.label} ({count('status', k)})</option>{/each}
    </select>
    {#if triaged}
      <select class="input" aria-label="Verdict" bind:value={verdict} data-testid="flow-findings-verdict">
        <option value="">All verdicts</option>
        {#each Object.entries(VERDICT) as [k, m] (k)}<option value={k}>{m.label} ({verdictCount(k)})</option>{/each}
      </select>
    {/if}
  </div>
  <ul class="ffv" data-testid="flow-findings">
    {#each findings as f (f.id)}
      <li data-testid="flow-finding-{f.id}" data-status={f.status}>
        <details class="ffv-item">
          <summary>
            <FlowBadge meta={severityMeta(f.severity)} />
            <span class="ffv-title" dir="auto">{f.title}</span>
            {#if f.verdict}<FlowBadge meta={VERDICT[f.verdict]} testid="flow-finding-verdict-{f.id}" />{/if}
            <FlowBadge meta={findingMeta(f.status)} testid="flow-finding-status-{f.id}" />
          </summary>
          <div class="ffv-body">
            <p class="ffv-meta">
              <span>{f.lens}</span><span>round {f.round}</span>
              {#if f.file_path}
                <button type="button" class="ffv-path" title="Open {f.file_path}" data-testid="flow-finding-file-{f.id}" onclick={() => openFile(f)}>
                  <code>{f.file_path}{f.line_start ? `:${f.line_start}` : ''}</code>
                </button>
              {/if}
              {#if f.duplicate_of}<span>duplicate of “{byId.get(f.duplicate_of)?.title ?? f.duplicate_of}”</span>{/if}
            </p>
            <p dir="auto"><strong>Claim</strong> {f.claim}</p>
            {#if f.evidence}<p dir="auto"><strong>Evidence</strong> {f.evidence}</p>{/if}
            {#if f.verifier_note}<p dir="auto"><strong>Verifier</strong> {f.verifier_note}</p>{/if}
            {#if f.meta?.request_ids?.length}
              <div class="ffv-reqs" data-testid="flow-finding-requests-{f.id}">
                <strong>Requests</strong>
                {#each f.meta.request_ids as id (id)}
                  {@const r = requests[id]}
                  <details ontoggle={(e) => { if (e.currentTarget.open) void loadRequest(id); }}>
                    <summary class="mono">{id}</summary>
                    <LoadState what="this request" variant="compact" loading={r === undefined} error={typeof r === 'string' ? r : null} empty={typeof r !== 'object'} onretry={() => void loadRequest(id)}>
                      {#if typeof r === 'object'}
                        <p class="mono" dir="ltr">{r.method} {r.path} on {r.target} → {r.status ?? r.error ?? '—'} · {r.elapsed_ms} ms · {r.profile ?? 'no account'}</p>
                        {#if r.excerpt}<pre class="ffv-pre" dir="ltr">{r.excerpt}</pre>{/if}
                      {/if}
                    </LoadState>
                  </details>
                {/each}
              </div>
            {/if}
            {#if f.reviewer_session_id || f.fixer_session_id}
              <p class="ffv-meta">
                {#if f.reviewer_session_id}<FlowThreadLink sessionId={f.reviewer_session_id} label="Reviewer’s thread" />{/if}
                {#if f.fixer_session_id}<FlowThreadLink sessionId={f.fixer_session_id} label="Fixer’s thread" />{/if}
              </p>
            {/if}
          </div>
        </details>
      </li>
    {:else}
      <li class="ffv-none">No findings match these filters.
        <button type="button" class="btn small" onclick={() => { search = ''; sev = ''; lens = ''; status = ''; verdict = ''; }}>Clear filters</button>
      </li>
    {/each}
  </ul>
{/if}

<style>
  .ffv-score {
    margin-block-end: 10px;
    font-size: var(--fs-s);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }
  .ffv-score p,
  .ffv-score ul {
    margin: 0;
  }
  .ffv-score summary {
    cursor: pointer;
  }
  .ffv-score ul {
    padding-inline-start: 16px;
    color: var(--text-dim);
  }
  .ffv-dim {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ffv-agents {
    list-style: none;
    margin: 0 0 12px;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
    gap: 6px;
    max-block-size: 32dvh;
    overflow-y: auto;
  }
  .ffv-people summary { font-size: var(--fs-s); cursor: pointer; padding-block: 8px; }
  .ffv-search { flex-basis: 100%; min-inline-size: 0; }
  .ffv-filters select { max-inline-size: 100%; }
  .ffv-meta {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 8px;
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ffv-path {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    min-inline-size: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    text-align: start;
    overflow-wrap: anywhere;
    cursor: pointer;
  }
  .ffv-path:hover {
    text-decoration: underline;
  }
  @media (pointer: coarse) {
    .ffv-path {
      min-block-size: var(--hit-min);
    }
  }
  .ffv-filters {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-block-end: 8px;
  }
  .ffv {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .ffv-item {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ffv-item summary {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    cursor: pointer;
    font-size: var(--fs-s);
  }
  li[data-status='refuted'] .ffv-title,
  li[data-status='deduped'] .ffv-title {
    color: var(--text-dim);
  }
  .ffv-title {
    flex: 1;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .ffv-body {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 0 10px 8px;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .ffv-body p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .ffv-body code {
    font-family: var(--font-mono);
  }
  .ffv-reqs {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .ffv-reqs summary {
    cursor: pointer;
    color: var(--accent-text);
  }
  .ffv-pre {
    max-block-size: 240px;
    margin: 0;
    padding: 6px;
    overflow: auto;
    border-radius: var(--radius-s);
    background: var(--bg);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .ffv-none {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
