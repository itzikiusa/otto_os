<script lang="ts">
  // Collapsible Review Intelligence & Governance Workbench mounted inside
  // FindingsBoard. Connects all Pass 5 AI Review capabilities end-to-end:
  // - Multi-lens duplicate clusters + first-finder attribution + persistent split (OT-15.05/06/22)
  // - Orphaned branch tracking, risk expiry transitions, future-path rule preview & real repo-rule contradictions (OT-15.11–14)
  // - Per-reviewer precision, missed-defect traces, lens cost per confirmed finding, unresolved brief & recurring component defects (OT-15.15–17/24/25)
  // - Competing fix comparison, unsafe-fix rationale + block enforcement, persisted linked regression test, per-attempt verification failures, before/after verification proof & finding-scoped rejected alternatives bundle (OT-15.04/07/08/09/10/23)
  import {
    api,
    acceptFinding,
    getFinding,
    waiveFinding,
    falsePositiveFinding,
  } from '../../lib/api/client';
  import type {
    Finding,
    FindingDetail,
    RepoRule,
    ReviewAgentState,
    SourceBranchStatusResp,
  } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { plural } from '../../lib/plural';
  import {
    fromApiFinding,
    loadWorkbenchSnapshot,
    partitionSplitFindings,
    saveWorkbenchSnapshot,
    type AnchoredFindingRecord,
    type FindingDecision,
  } from './reviewFindingsModel';
  import {
    clusterDuplicateReports,
    splitGroupedReport,
    type FindingCluster,
  } from './reviewClustering';
  import { selectedEvidence, type WorkbenchMeta } from './findingWorkbench/evidence';
  import AnalyticsTab from './findingWorkbench/AnalyticsTab.svelte';
  import EvidenceTab from './findingWorkbench/EvidenceTab.svelte';
  import GovernanceTab from './findingWorkbench/GovernanceTab.svelte';
  import {
    evaluateAcceptedRiskExpiries,
    expireDueAcceptedRisks,
    trackOrphanedBranchFindings,
    type AcceptedRiskRecord,
    type BranchLifecycleStatus,
  } from './reviewGovernance';
  import { exportUnresolvedBrief } from './reviewAnalytics';
  import { extractUnsafeFixBlocks } from './reviewFixEvidence';

  interface Props {
    reviewId: string;
    workspaceId?: string;
    repoId?: string;
    findings: readonly Finding[];
    details?: Readonly<Record<string, FindingDetail>>;
    reviewedRevision?: string;
    reviewedBaseRevision?: string | null;
    sourceBranch?: string | null;
    diffPaths?: readonly string[];
    omittedPaths?: readonly string[];
    reviewAgents?: readonly ReviewAgentState[];
    releaseTag?: string | null;
    readOnly?: boolean;
    ensureDetailsLoaded?: () => Promise<Record<string, FindingDetail>>;
    onfindingupdated?: (f: Finding) => void;
    onunsafeblockschange?: (blocks: Record<string, string>) => void;
  }

  let {
    reviewId,
    workspaceId = '',
    repoId = '',
    findings,
    details = {},
    reviewedRevision = 'HEAD',
    reviewedBaseRevision = null,
    sourceBranch = null,
    diffPaths = [],
    omittedPaths = [],
    reviewAgents = [],
    releaseTag = null,
    readOnly = false,
    ensureDetailsLoaded,
    onfindingupdated,
    onunsafeblockschange,
  }: Props = $props();

  type WorkbenchTab = 'clusters' | 'governance' | 'analytics' | 'evidence';
  let activeTab: WorkbenchTab = $state('clusters');
  let meta: WorkbenchMeta = $state.raw({});
  let savedAnchors: Record<string, AnchoredFindingRecord> = $state.raw({});
  let hydratedDetails: Record<string, FindingDetail> = $state.raw({});
  const mergedDetails = $derived<Record<string, FindingDetail>>({
    ...hydratedDetails,
    ...details,
  });

  // Real server-loaded governance data (OT-15.11, OT-15.14)
  let remoteBranchStatus = $state<SourceBranchStatusResp | null>(null);
  let repoRules: RepoRule[] = $state([]);

  const storageKey = $derived(`otto.review.workbench.v1.${reviewId}`);

  $effect(() => {
    const snap = loadWorkbenchSnapshot<WorkbenchMeta>(storageKey);
    meta = snap.meta ?? {};
    const anchorMap: Record<string, AnchoredFindingRecord> = {};
    for (const f of snap.findings) {
      anchorMap[f.id] = f;
    }
    savedAnchors = anchorMap;
    if (snap.meta?.upcomingPathsInput !== undefined) {
      upcomingPathsText = snap.meta.upcomingPathsInput;
    }
    releaseInput = snap.meta?.activeReleaseTag ?? releaseTag ?? '';
  });

  // Eagerly hydrate canonical finding details (created event triggers, source_lens,
  // ingestion report_order/reported_at, diff_side, reviewed_revision) before
  // grouping, analytics, or brief export (OT-15.05, OT-15.06, OT-15.15, OT-15.24).
  const detailFetchInFlight = new Set<string>();
  async function ensureWorkbenchDetailsLoaded(): Promise<Record<string, FindingDetail>> {
    let parentDetails: Record<string, FindingDetail> = {};
    if (ensureDetailsLoaded) {
      try {
        parentDetails = await ensureDetailsLoaded();
      } catch {
        // Fall through to direct fetch below for any remaining missing rows.
      }
    }
    const combined: Record<string, FindingDetail> = {
      ...hydratedDetails,
      ...details,
      ...parentDetails,
    };
    const missing = findings.filter((f) => !combined[f.id]);
    if (missing.length > 0) {
      const fetched = await Promise.all(
        missing.map(async (f) => {
          try {
            return await getFinding(f.id);
          } catch {
            return null;
          }
        }),
      );
      const next = { ...hydratedDetails };
      for (const d of fetched) {
        if (d) {
          next[d.finding.id] = d;
          combined[d.finding.id] = d;
        }
      }
      hydratedDetails = next;
    }
    return combined;
  }

  $effect(() => {
    if (findings.length === 0) return;
    const missing = findings.filter(
      (f) => !mergedDetails[f.id] && !detailFetchInFlight.has(f.id),
    );
    if (missing.length === 0) return;
    let alive = true;
    for (const f of missing) detailFetchInFlight.add(f.id);
    void Promise.all(
      missing.map(async (f) => {
        try {
          return await getFinding(f.id);
        } catch {
          return null;
        } finally {
          detailFetchInFlight.delete(f.id);
        }
      }),
    ).then((rows) => {
      if (!alive) return;
      const next = { ...hydratedDetails };
      let changed = false;
      for (const d of rows) {
        if (d) {
          next[d.finding.id] = d;
          changed = true;
        }
      }
      if (changed) hydratedDetails = next;
    });
    return () => {
      alive = false;
    };
  });

  // OT-15.11: Verify PR source branch against the PR source repository's actual
  // remote ref (never conflating local-only branches with remote state, and
  // distinguishing unavailable remote state from a confirmed deletion).
  $effect(() => {
    const rid = reviewId.trim();
    if (!rid) {
      remoteBranchStatus = null;
      return;
    }
    let alive = true;
    const qs = sourceBranch?.trim()
      ? `?branch=${encodeURIComponent(sourceBranch.trim())}`
      : '';
    void api
      .get<SourceBranchStatusResp>(
        `/reviews/${encodeURIComponent(rid)}/source-branch-status${qs}`,
      )
      .then((res) => {
        if (alive) remoteBranchStatus = res;
      })
      .catch(() => {
        if (alive) {
          remoteBranchStatus = sourceBranch?.trim()
            ? {
                source_branch: sourceBranch.trim(),
                status: 'unavailable',
                checked_remote: true,
                detail: 'Couldn’t reach the server or PR remote to verify branch status.',
              }
            : null;
        }
      });
    return () => {
      alive = false;
    };
  });

  // Load REAL workspace repository rules for contradiction checks (OT-15.14).
  $effect(() => {
    const ws = workspaceId.trim();
    if (!ws) {
      repoRules = [];
      return;
    }
    let alive = true;
    void api
      .get<RepoRule[]>(`/workspaces/${encodeURIComponent(ws)}/repo-rules`)
      .then((rows) => {
        if (alive) repoRules = rows;
      })
      .catch(() => {
        if (alive) repoRules = [];
      });
    return () => {
      alive = false;
    };
  });

  // OT-15.05/06/15/22/24: Always derive authoritative decision from server
  // `finding.status` (never let stale split-time cached decisions override board
  // actions!) and prefer canonical created-event metadata over cached fallbacks.
  const anchoredFindings = $derived.by((): AnchoredFindingRecord[] => {
    const splitOverrides = meta.splitIds ?? {};
    const effectiveRelease = releaseInput.trim() || releaseTag || null;
    return findings.map((f, idx) => {
      const saved = savedAnchors[f.id] ?? null;
      const base = fromApiFinding(f, {
        revision: reviewedRevision,
        baseRevision: reviewedBaseRevision,
        detail: mergedDetails[f.id] ?? null,
        savedAnchor: saved,
        fallbackSeq: idx,
        sourceBranch: sourceBranch ?? saved?.source_branch ?? null,
        release: effectiveRelease ?? saved?.release ?? null,
      });
      return {
        ...base,
        split_from_group_id: splitOverrides[f.id] ?? saved?.split_from_group_id ?? null,
      };
    });
  });

  // Propagate unsafe-fix auto-apply blocks up to FindingsBoard -> FindingActions (OT-15.07).
  $effect(() => {
    onunsafeblockschange?.(extractUnsafeFixBlocks(meta.unsafeAnnotations));
  });

  function persistMeta(next: WorkbenchMeta, customFindings?: readonly AnchoredFindingRecord[]): void {
    meta = next;
    // Only overwrite persisted finding anchors once canonical details are loaded
    // (or explicitly supplied), avoiding caching unhydrated fallback guesses.
    const allHydrated = findings.every((f) => Boolean(mergedDetails[f.id]));
    const findingsToSave = customFindings ?? (allHydrated ? anchoredFindings : Object.values(savedAnchors));
    saveWorkbenchSnapshot(storageKey, findingsToSave, next);
  }

  // --- Clusters & Split (OT-15.05, OT-15.06, OT-15.22) ---
  const splitPartition = $derived(partitionSplitFindings(anchoredFindings));
  const clusters = $derived(clusterDuplicateReports(splitPartition.unsplit));
  const splitStandalone = $derived(splitPartition.split);
  const multiClusters = $derived(clusters.filter((c) => c.members.length > 1));

  function handleSplitCluster(cluster: FindingCluster): void {
    if (readOnly) return;
    const decisionsById: Record<string, FindingDecision> = {};
    for (const m of cluster.members) decisionsById[m.id] = m.decision;
    const split = splitGroupedReport(cluster, decisionsById, 'maintainer', new Date().toISOString());
    // OT-15.22: Persist grouping (`splitIds`) independently of status!
    // Never cache split-time decisions that could override later board actions.
    const nextSplit = { ...(meta.splitIds ?? {}) };
    for (const sf of split.split_findings) {
      if (sf.split_from_group_id) nextSplit[sf.id] = sf.split_from_group_id;
    }
    const { decisions: _dropLegacyDecisions, ...restMeta } = meta;
    persistMeta({ ...restMeta, splitIds: nextSplit });
    toasts.success(
      'Cluster split',
      `${plural(split.split_findings.length, 'finding')} separated — apply independent decisions below.`,
    );
  }

  let decidingId = $state('');
  async function applyMemberDecision(f: AnchoredFindingRecord, next: FindingDecision): Promise<void> {
    if (readOnly || decidingId) return;
    decidingId = f.id;
    try {
      let updated: Finding | null = null;
      if (next === 'accepted') {
        updated = await acceptFinding(f.id);
      } else if (next === 'waived') {
        updated = await waiveFinding(f.id, 'Independent split decision');
      } else if (next === 'false_positive') {
        updated = await falsePositiveFinding(f.id, 'Independent split decision');
      } else if (next === 'open') {
        updated = await api.post<Finding>(`/findings/${encodeURIComponent(f.id)}/reopen`, {
          reason: 'Independent split decision',
        });
      }
      if (updated) onfindingupdated?.(updated);
      toasts.success('Decision saved', `${f.title} → ${next}`);
    } catch (e) {
      toastError('Couldn’t update finding decision', e);
    } finally {
      decidingId = '';
    }
  }

  // --- Governance (OT-15.11, OT-15.12, OT-15.13, OT-15.14) ---
  let upcomingPathsText = $state('');
  let checkDate = $state(new Date().toISOString().slice(0, 10));

  // OT-15.11: Orphaned branch tracking against PR source repository remote ref
  // (distinguishing unavailable remote state from confirmed deletion).
  const branchTracked = $derived.by(() => {
    if (!remoteBranchStatus || !remoteBranchStatus.source_branch) return [];
    const statusByBranch: Record<string, BranchLifecycleStatus> = {
      [remoteBranchStatus.source_branch]: remoteBranchStatus.status,
    };
    return trackOrphanedBranchFindings(
      anchoredFindings,
      { statusByBranch, fallbackUnavailable: remoteBranchStatus.status === 'unavailable' },
      new Date().toISOString(),
    );
  });

  const orphanedFindings = $derived(
    branchTracked.filter(
      (t) => t.branch_status === 'disappeared' && t.orphaned_since !== null,
    ),
  );
  const branchStateUnavailable = $derived(
    remoteBranchStatus?.status === 'unavailable' ? remoteBranchStatus : null,
  );

  // OT-15.12: Persisted per-finding risk review dates (no hardcoded 2099 default).
  const riskEligibleFindings = $derived(
    anchoredFindings.filter((f) => f.decision === 'waived' || f.decision === 'accepted'),
  );

  function setRiskDate(findingId: string, date: string): void {
    const nextDates = { ...(meta.riskDates ?? {}) };
    if (date.trim()) {
      nextDates[findingId] = date.trim();
    } else {
      delete nextDates[findingId];
    }
    persistMeta({ ...meta, riskDates: nextDates });
  }

  const riskExpiryReport = $derived.by(() => {
    const riskDates = meta.riskDates ?? {};
    const records: AcceptedRiskRecord[] = riskEligibleFindings
      .filter((f) => Boolean(riskDates[f.id]?.trim()))
      .map((f) => ({
        finding: f,
        review_date: riskDates[f.id],
        risk_owner: f.reviewer,
        rationale: f.title,
        expired: false,
        previous_decision: null,
        reopened_reason: null,
      }));
    return evaluateAcceptedRiskExpiries(records, checkDate);
  });

  // OT-15.12: Idempotently expire due accepted risks on their recorded review
  // date automatically (without requiring manual click), preserving later risks.
  const autoExpiredHandled = new Set<string>();
  $effect(() => {
    if (readOnly || applyingExpiries) return;
    const due = riskExpiryReport.records.filter(
      (r) =>
        r.expired &&
        !autoExpiredHandled.has(`${r.finding.id}:${r.review_date}:${checkDate}`),
    );
    if (due.length === 0) return;
    for (const r of due) {
      autoExpiredHandled.add(`${r.finding.id}:${r.review_date}:${checkDate}`);
    }
    let alive = true;
    applyingExpiries = true;
    const riskDates = meta.riskDates ?? {};
    void expireDueAcceptedRisks(
      riskEligibleFindings,
      riskDates,
      checkDate,
      (fid, payload) => api.post<Finding>(`/findings/${encodeURIComponent(fid)}/reopen`, payload),
    )
      .then(({ results }) => {
        if (!alive) return;
        for (const updated of results) onfindingupdated?.(updated);
      })
      .catch(() => {
        for (const r of due) {
          autoExpiredHandled.delete(`${r.finding.id}:${r.review_date}:${checkDate}`);
        }
      })
      .finally(() => {
        if (alive) applyingExpiries = false;
      });
    return () => {
      alive = false;
    };
  });

  let applyingExpiries = $state(false);
  async function applyExpiredRisks(): Promise<void> {
    if (readOnly || applyingExpiries) return;
    const due = riskExpiryReport.records.filter((r) => r.expired);
    if (due.length === 0) return;
    applyingExpiries = true;
    try {
      const { results } = await expireDueAcceptedRisks(
        riskEligibleFindings,
        meta.riskDates ?? {},
        checkDate,
        (fid, payload) => api.post<Finding>(`/findings/${encodeURIComponent(fid)}/reopen`, payload),
      );
      for (const updated of results) onfindingupdated?.(updated);
      toasts.success(
        'Expired risks reopened',
        `${plural(results.length, 'finding')} transitioned back to open.`,
      );
    } catch (e) {
      toastError('Couldn’t apply risk expiry transition', e);
    } finally {
      applyingExpiries = false;
    }
  }

  let releaseInput = $state('');
  const brief = $derived(
    exportUnresolvedBrief(`Review ${reviewId.slice(0, 8)} brief`, reviewedRevision, anchoredFindings),
  );
  let selectedFindingId = $state('');
  const evidence = $derived(selectedEvidence(selectedFindingId, anchoredFindings, mergedDetails, meta));

  const tabs = $derived<TabItem<WorkbenchTab>[]>([
    { id: 'clusters', label: 'Clusters', count: multiClusters.length || clusters.length + splitStandalone.length },
    {
      id: 'governance',
      label: 'Governance & Rules',
      count: riskExpiryReport.expired_count + orphanedFindings.length || undefined,
    },
    { id: 'analytics', label: 'Analytics & Brief', count: brief.items.length },
    {
      id: 'evidence',
      label: 'Evidence',
      count: evidence.count || undefined,
    },
  ]);
</script>

<section class="wb-panel" aria-label="Review intelligence workbench" data-testid="finding-workbench">
  <Tabs
    label="Review workbench sections"
    {tabs}
    value={activeTab}
    onchange={(id) => (activeTab = id)}
    idBase="finding-wb"
    size="s"
  />

  {#if activeTab === 'clusters'}
    <div class="wb-body" role="tabpanel" id="finding-wb-panel-clusters" aria-labelledby="finding-wb-tab-clusters">
      {#if clusters.length === 0 && splitStandalone.length === 0}
        <p class="wb-dim">No findings to cluster yet.</p>
      {:else}
        {#each clusters as cluster (cluster.cluster_id)}
          <div class="wb-row">
            <div class="wb-row-head">
              <strong class="wb-title">{cluster.trigger_condition || cluster.path}</strong>
              <Badge tone="info" label={`First: ${cluster.first_identified_by}`} />
              <Badge label={plural(cluster.members.length, 'report')} />
              {#if cluster.members.length > 1 && !readOnly}
                <button class="btn small ghost" onclick={() => handleSplitCluster(cluster)}>
                  Split decisions
                </button>
              {/if}
            </div>
            <div class="wb-meta">
              <span class="mono">{cluster.path}</span>
              <span>Lenses: {cluster.lenses.join(', ')}</span>
              {#if cluster.corroborated_by.length > 0}
                <span>Corroborated by {cluster.corroborated_by.join(', ')}</span>
              {/if}
            </div>
            <div class="wb-member-list">
              {#each cluster.members as m (m.id)}
                <span class="wb-chip mono">
                  {m.side}@{m.revision.slice(0, 8)}:{m.line} · {m.reviewer} ({m.decision})
                </span>
              {/each}
            </div>
          </div>
        {/each}

        {#if splitStandalone.length > 0}
          <div class="wb-subhead">Split findings (independent decisions)</div>
          {#each splitStandalone as f (f.id)}
            <div class="wb-row" data-split-finding={f.id}>
              <div class="wb-row-head">
                <strong class="wb-title">{f.title}</strong>
                <Badge tone="neutral" label={`${f.side} @ ${f.revision.slice(0, 8)}`} />
                <Badge tone="info" label={f.reviewer} />
                {#if !readOnly}
                  <select
                    class="input wb-select"
                    aria-label={`Decision for ${f.title}`}
                    value={f.decision}
                    disabled={decidingId === f.id}
                    onchange={(e) =>
                      void applyMemberDecision(
                        f,
                        (e.currentTarget as HTMLSelectElement).value as FindingDecision,
                      )}
                  >
                    <option value="open">Open</option>
                    <option value="accepted">Accepted</option>
                    <option value="waived">Waived</option>
                    <option value="false_positive">False positive</option>
                  </select>
                {:else}
                  <Badge label={f.decision} />
                {/if}
              </div>
              <div class="wb-meta">
                <span class="mono">{f.path}:{f.line}</span>
                <span>Trigger: {f.trigger_condition}</span>
              </div>
            </div>
          {/each}
        {/if}
      {/if}
    </div>
  {/if}
  <GovernanceTab
    active={activeTab === 'governance'}
    {anchoredFindings} {diffPaths} {repoRules} {orphanedFindings}
    {branchStateUnavailable} {riskEligibleFindings} {riskExpiryReport}
    {applyingExpiries} bind:checkDate bind:upcomingPathsText
    {meta} {persistMeta} {setRiskDate} {applyExpiredRisks} {readOnly}
  />
  <!-- Keep both editors mounted so switching tabs preserves unfinished input. -->
  <AnalyticsTab
    active={activeTab === 'analytics'}
    bind:releaseInput {releaseTag} {brief} {reviewId} {repoId} {workspaceId} {reviewAgents}
    {reviewedRevision} {reviewedBaseRevision} {findings} {anchoredFindings}
    {savedAnchors} {sourceBranch} ensureDetailsLoaded={ensureWorkbenchDetailsLoaded}
    {diffPaths} {omittedPaths} {meta} {persistMeta} {readOnly}
  />
  <EvidenceTab
    active={activeTab === 'evidence'}
    bind:selectedFindingId {evidence} {findings} {anchoredFindings}
    {reviewedRevision} {reviewedBaseRevision} {meta} {persistMeta} {readOnly} {onfindingupdated}
  />
</section>

<style>
  .wb-panel {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    padding-block: 8px;
    padding-inline: 12px;
    margin-block: 8px;
  }
  .wb-panel :global(.wb-body) {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block-start: 8px;
  }
  .wb-panel :global(.wb-row) {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
  .wb-panel :global(.wb-warn-box) {
    border-color: color-mix(in srgb, var(--warning) 50%, var(--border));
    background: var(--warning-soft);
  }
  .wb-panel :global(.wb-warn-line) {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .wb-panel :global(.wb-subhead) {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding-block-start: 4px;
  }
  .wb-panel :global(.wb-row-head) {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .wb-panel :global(.wb-title) {
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text);
  }
  .wb-panel :global(.wb-meta) {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .wb-panel :global(.wb-member-list),
  .wb-panel :global(.wb-list-compact) {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .wb-panel :global(.wb-list-compact) {
    flex-direction: column;
  }
  .wb-panel :global(.wb-chip) {
    font-size: var(--fs-xs);
    padding-block: 1px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text);
  }
  .wb-panel :global(.wb-form) {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .wb-panel :global(.wb-field) {
    flex: 1 1 150px;
    font-size: var(--fs-xs);
  }
  .wb-panel :global(.wb-num) {
    inline-size: 78px;
    font-size: var(--fs-xs);
  }
  .wb-panel :global(.wb-select),
  .wb-panel :global(.wb-date) {
    font-size: var(--fs-xs);
  }
  .wb-panel :global(.wb-dim) {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
</style>
