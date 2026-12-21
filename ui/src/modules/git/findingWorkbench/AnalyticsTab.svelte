<script lang="ts">
  import type { Finding, FindingDetail, ReviewAgentState } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { toasts } from '../../../lib/toast.svelte';
  import { plural } from '../../../lib/plural';
  import {
    buildEffectiveLensCosts,
    buildReviewedChangeRecords,
    compareReviewerPrecision,
    computeLensCostPerConfirmed,
    exportUnresolvedBrief,
    loadRepoReleaseHistory,
    resolveIncidentRevision,
    saveRepoReleaseHistory,
    surfaceRecurringComponentDefects,
    trackMissedDefects,
    upsertRepoReleaseSnapshot,
    type ComponentRule,
    type EscapedDefect,
    type LensRunCost,
    type ReleaseFindingRecord,
  } from '../reviewAnalytics';
  import {
    fromApiFinding,
    type AnchoredFindingRecord,
    type DiffSide,
  } from '../reviewFindingsModel';
  import type { WorkbenchMeta } from './evidence';

  interface Props {
    active: boolean;
    brief: ReturnType<typeof exportUnresolvedBrief>;
    releaseInput: string;
    releaseTag: string | null;
    reviewId: string;
    repoId?: string;
    workspaceId?: string;
    reviewedRevision: string;
    reviewedBaseRevision: string | null;
    reviewAgents: readonly ReviewAgentState[];
    findings?: readonly Finding[];
    anchoredFindings: readonly AnchoredFindingRecord[];
    savedAnchors?: Readonly<Record<string, AnchoredFindingRecord>>;
    sourceBranch?: string | null;
    ensureDetailsLoaded?: () => Promise<Record<string, FindingDetail>>;
    diffPaths: readonly string[];
    omittedPaths: readonly string[];
    meta: WorkbenchMeta;
    persistMeta: (next: WorkbenchMeta) => void;
    readOnly: boolean;
  }
  let {
    active, brief, releaseInput = $bindable(), releaseTag, reviewId, repoId = '', workspaceId = '',
    reviewedRevision, reviewedBaseRevision, reviewAgents, findings = [], anchoredFindings,
    savedAnchors = {}, sourceBranch = null, ensureDetailsLoaded, diffPaths, omittedPaths,
    meta, persistMeta, readOnly,
  }: Props = $props();

  // --- Analytics, Escaped Defects, Lens Cost, Brief & Recurring Defects (OT-15.15/16/17/24/25) ---
  const precisionRows = $derived(compareReviewerPrecision(anchoredFindings));

  // OT-15.24: Hydrate authoritative finding anchors (`created` events) BEFORE
  // building and copying the unresolved brief so direct reload without card
  // expansion always preserves exact old/base vs new/head anchors.
  let copyingBrief = $state(false);
  async function copyUnresolvedBrief(): Promise<void> {
    if (copyingBrief) return;
    copyingBrief = true;
    try {
      let effectiveBrief = brief;
      if (ensureDetailsLoaded && findings.length > 0) {
        const hydrated = await ensureDetailsLoaded();
        const effectiveRelease = releaseInput.trim() || releaseTag || null;
        const freshAnchored = findings.map((f, idx) =>
          fromApiFinding(f, {
            revision: reviewedRevision,
            baseRevision: reviewedBaseRevision,
            detail: hydrated[f.id] ?? null,
            savedAnchor: savedAnchors[f.id] ?? null,
            fallbackSeq: idx,
            sourceBranch: sourceBranch ?? savedAnchors[f.id]?.source_branch ?? null,
            release: effectiveRelease ?? savedAnchors[f.id]?.release ?? null,
          }),
        );
        effectiveBrief = exportUnresolvedBrief(
          `Review ${reviewId.slice(0, 8)} brief`,
          reviewedRevision,
          freshAnchored,
        );
      }
      await copyWithToast(effectiveBrief.markdown, 'Unresolved brief');
    } finally {
      copyingBrief = false;
    }
  }

  // OT-15.17: Lens cost per confirmed finding (never hardcode $0.0000 for unknown costs).
  let costLens = $state('');
  let costUsd = $state('0.25');
  let costTokens = $state('12000');

  const effectiveLensCosts = $derived(
    buildEffectiveLensCosts(reviewAgents, meta.lensCosts ?? []),
  );

  const lensCostRows = $derived(
    computeLensCostPerConfirmed(effectiveLensCosts, anchoredFindings),
  );

  function addLensCost(): void {
    if (readOnly || !costLens.trim()) return;
    const usd = Number.parseFloat(costUsd);
    const tok = Number.parseInt(costTokens, 10);
    const entry: LensRunCost = {
      lens: costLens.trim(),
      cost_usd: Number.isFinite(usd) && usd >= 0 ? usd : 0,
      input_tokens: Number.isFinite(tok) && tok >= 0 ? tok : 0,
      output_tokens: 0,
      duration_ms: 0,
      cost_known: true,
    };
    persistMeta({ ...meta, lensCosts: [...(meta.lensCosts ?? []), entry] });
    costLens = '';
  }

  // OT-15.16: Escaped defect / incident tracking — resolve revision from
  // selected side (`old` -> base, `new` -> head) and supply BOTH base & head records.
  let incidentRef = $state('');
  let incidentPath = $state('');
  let incidentLine = $state('1');
  let incidentSide: DiffSide = $state('new');
  let incidentSummary = $state('');

  const reviewedChangeRecords = $derived(
    buildReviewedChangeRecords({
      reviewId,
      reviewedRevision,
      reviewedBaseRevision,
      diffPaths,
      omittedPaths,
      anchoredFindings,
    }),
  );

  const escapedTraces = $derived(
    trackMissedDefects(meta.escapedDefects ?? [], reviewedChangeRecords, anchoredFindings),
  );

  function recordEscapedDefect(): void {
    if (readOnly || !incidentRef.trim() || !incidentPath.trim()) return;
    const lineNum = Number.parseInt(incidentLine, 10);
    const defect: EscapedDefect = {
      defect_id: `inc-${Date.now()}`,
      issue_ref: incidentRef.trim(),
      introduced_in_revision: resolveIncidentRevision(
        incidentSide,
        reviewedRevision,
        reviewedBaseRevision,
      ),
      path: incidentPath.trim(),
      line: Number.isFinite(lineNum) && lineNum > 0 ? lineNum : 1,
      side: incidentSide,
      summary: incidentSummary.trim() || incidentRef.trim(),
      severity: 'high',
      detected_at: new Date().toISOString(),
    };
    persistMeta({ ...meta, escapedDefects: [...(meta.escapedDefects ?? []), defect] });
    incidentRef = '';
    incidentPath = '';
    incidentSummary = '';
  }

  // OT-15.25: Recurring component defects across releases aggregated by
  // repository across multiple review IDs (deduplicated; retagging one review
  // replaces its release tag instead of double-counting).
  let compNameInput = $state('');
  let compGlobInput = $state('');
  const repoReleaseScope = $derived(repoId.trim() || workspaceId.trim() || reviewId);
  let repoReleaseHistory = $state.raw<ReleaseFindingRecord[]>([]);

  $effect(() => {
    repoReleaseHistory = loadRepoReleaseHistory(repoReleaseScope);
  });

  const allReleaseRecords = $derived.by((): ReleaseFindingRecord[] => {
    const baseHistory =
      repoReleaseHistory.length > 0 ? repoReleaseHistory : (meta.releaseHistory ?? []);
    const curRel = releaseInput.trim() || releaseTag || '';
    if (!curRel) return baseHistory;
    return upsertRepoReleaseSnapshot(baseHistory, reviewId, curRel, anchoredFindings);
  });

  const releaseOrder = $derived([...new Set(allReleaseRecords.map((r) => r.release))]);
  const recurringDefects = $derived(
    surfaceRecurringComponentDefects(allReleaseRecords, releaseOrder, meta.componentRules ?? []),
  );

  function snapshotCurrentRelease(): void {
    if (readOnly || !releaseInput.trim()) return;
    const rel = releaseInput.trim();
    const existing = loadRepoReleaseHistory(repoReleaseScope);
    const updated = upsertRepoReleaseSnapshot(existing, reviewId, rel, anchoredFindings);
    saveRepoReleaseHistory(repoReleaseScope, updated);
    repoReleaseHistory = updated;
    persistMeta({
      ...meta,
      activeReleaseTag: rel,
      releaseHistory: updated,
    });
    toasts.success('Release snapshot saved', `${rel} (${plural(anchoredFindings.length, 'finding')})`);
  }

  function addComponentRule(): void {
    if (readOnly || !compNameInput.trim() || !compGlobInput.trim()) return;
    const rule: ComponentRule = {
      component: compNameInput.trim(),
      path_glob: compGlobInput.trim(),
    };
    persistMeta({ ...meta, componentRules: [...(meta.componentRules ?? []), rule] });
    compNameInput = '';
    compGlobInput = '';
  }

</script>

{#if active}
  <div class="wb-body" role="tabpanel" id="finding-wb-panel-analytics" aria-labelledby="finding-wb-tab-analytics">
    <!-- OT-15.24: Unresolved-only maintainer brief -->
    <div class="wb-row">
      <div class="wb-row-head">
        <strong class="wb-title">
          Unresolved-only maintainer brief ({brief.items.length} open · {brief.omitted_resolved_count} omitted)
        </strong>
        <button class="btn small ghost" disabled={copyingBrief} onclick={() => void copyUnresolvedBrief()}>
          <Icon name="copy" size={12} /> {copyingBrief ? 'Loading anchors…' : 'Copy brief'}
        </button>
      </div>
      <div class="wb-meta">
        <span>Base: <code>{reviewedBaseRevision?.slice(0, 10) || '—'}</code></span>
        <span>Head: <code>{reviewedRevision.slice(0, 10)}</code></span>
      </div>
    </div>

    <!-- OT-15.15: Per-actual-reviewer precision -->
    {#if precisionRows.length > 0}
      <div class="wb-row">
        <strong class="wb-title">Reviewer precision (adjudicated)</strong>
        {#each precisionRows as row (`${row.reviewer}:${row.lens}`)}
          <div class="wb-meta">
            <strong>{row.reviewer}</strong>
            <span>{row.lens}</span>
            <span>TP {row.true_positives} · FP {row.false_positives}</span>
            <Badge
              tone={row.precision !== null && row.precision >= 0.7 ? 'ok' : 'neutral'}
              label={row.precision === null ? 'Unadjudicated' : `${Math.round(row.precision * 100)}% precision`}
            />
          </div>
        {/each}
      </div>
    {/if}

    <!-- OT-15.17: Lens cost per confirmed finding -->
    <div class="wb-row">
      <strong class="wb-title">Cost per confirmed finding by lens</strong>
      {#if lensCostRows.length > 0}
        {#each lensCostRows as row (row.lens)}
          <div class="wb-meta">
            <strong>{row.lens}</strong>
            {#if row.cost_known}
              <span>${row.total_cost_usd.toFixed(4)}</span>
            {:else}
              <span>Cost unavailable</span>
            {/if}
            <span>{row.confirmed_findings} confirmed</span>
            {#if !row.cost_known}
              <Badge tone="neutral" label="Cost unavailable" />
            {:else if row.cost_per_confirmed_usd !== null}
              <Badge tone="ok" label={`$${row.cost_per_confirmed_usd.toFixed(4)} / confirmed`} />
            {:else if row.zero_confirmed_warning}
              <Badge tone="warn" label="0 confirmed findings (spent)" />
            {:else}
              <Badge tone="neutral" label="0 confirmed" />
            {/if}
          </div>
        {/each}
      {/if}
      {#if !readOnly}
        <div class="wb-form">
          <input class="input wb-field" type="text" dir="ltr" aria-label="Lens name for cost" placeholder="Lens (e.g. security)" bind:value={costLens} />
          <input class="input wb-num" type="number" step="0.01" min="0" aria-label="Lens cost USD" placeholder="USD" bind:value={costUsd} />
          <input class="input wb-num" type="number" step="100" min="0" aria-label="Lens tokens" placeholder="Tokens" bind:value={costTokens} />
          <button class="btn small" disabled={!costLens.trim()} onclick={addLensCost}>Record lens cost</button>
        </div>
      {/if}
    </div>

    <!-- OT-15.16: Missed defects / incidents traced to review history -->
    <div class="wb-row">
      <strong class="wb-title">Missed defects traced to reviewed changes</strong>
      {#if !readOnly}
        <div class="wb-form">
          <input class="input wb-field" type="text" dir="ltr" aria-label="Incident or issue reference" placeholder="Incident ref (e.g. INC-402)" bind:value={incidentRef} />
          <input class="input wb-field" type="text" dir="ltr" aria-label="Affected file path" placeholder="Path (e.g. src/auth.rs)" bind:value={incidentPath} />
          <input class="input wb-num" type="number" min="1" aria-label="Affected line" bind:value={incidentLine} />
          <select class="input wb-select" aria-label="Affected diff side" bind:value={incidentSide}>
            <option value="new">New side</option>
            <option value="old">Old side</option>
          </select>
          <input class="input wb-field" type="text" dir="auto" aria-label="Incident summary" placeholder="Summary" bind:value={incidentSummary} />
          <button class="btn small" disabled={!incidentRef.trim() || !incidentPath.trim()} onclick={recordEscapedDefect}>
            Trace incident
          </button>
        </div>
      {/if}
      {#if escapedTraces.length > 0}
        {#each escapedTraces as tr (tr.defect.defect_id)}
          <div class="wb-meta">
            <strong>{tr.defect.issue_ref}</strong>
            <span class="mono">{tr.defect.path}:{tr.defect.line} ({tr.defect.side})</span>
            <Badge
              tone={tr.cause === 'prior_finding_dismissed' ? 'warn' : 'bad'}
              label={tr.cause}
            />
            {#if tr.related_finding_id}
              <span>Dismissed finding <code>{tr.related_finding_id.slice(0, 8)}</code></span>
            {/if}
          </div>
        {/each}
      {:else}
        <p class="wb-dim">No escaped defects linked to this review.</p>
      {/if}
    </div>

    <!-- OT-15.25: Recurring component defects across releases -->
    <div class="wb-row">
      <strong class="wb-title">Recurring defects by component across releases</strong>
      {#if !readOnly}
        <div class="wb-form">
          <input class="input wb-field" type="text" dir="ltr" aria-label="Release tag" placeholder="Release tag (e.g. v2.4.0)" bind:value={releaseInput} />
          <button class="btn small" disabled={!releaseInput.trim()} onclick={snapshotCurrentRelease}>
            Tag review release
          </button>
          <input class="input wb-field" type="text" dir="ltr" aria-label="Component name" placeholder="Component (e.g. auth)" bind:value={compNameInput} />
          <input class="input wb-field" type="text" dir="ltr" aria-label="Component path glob" placeholder="Glob (e.g. src/auth/**)" bind:value={compGlobInput} />
          <button class="btn small ghost" disabled={!compNameInput.trim() || !compGlobInput.trim()} onclick={addComponentRule}>
            Map component
          </button>
        </div>
      {/if}
      {#if recurringDefects.length > 0}
        {#each recurringDefects as rd (`${rd.component}:${rd.defect_signature}`)}
          <div class="wb-meta">
            <strong>{rd.component}</strong>
            <span>{rd.defect_signature}</span>
            <Badge tone={rd.trend === 'increasing' ? 'bad' : 'warn'} label={`${rd.trend} (${rd.total_occurrences}×)`} />
            <span>Releases: {rd.distinct_releases.join(' → ')}</span>
          </div>
        {/each}
      {:else}
        <p class="wb-dim">Tag findings across 2+ releases to surface recurring component defects.</p>
      {/if}
    </div>
  </div>
{/if}
