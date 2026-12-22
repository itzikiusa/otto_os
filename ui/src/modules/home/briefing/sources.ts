// Read-only on-demand source loaders and evidence navigation for MorningBriefing.
// Never sends messages, runs agents, starts builds or triggers active provider checks.

import { api, ApiError } from '../../../lib/api/client';
import { mcpCpApi } from '../../../lib/api/mcp';
import { insightsApi } from '../../../lib/api/insights';
import { k8sApi } from '../../../lib/api/k8s';
import type {
  GitAccount,
  InsightReport,
  JenkinsController,
  JenkinsPin,
  K8sMonitorOverviewRow,
  McpApproval,
  Notice,
  PersonalAgentListItem,
  PrListResp,
  Repo,
  Review,
  ScheduledTask,
} from '../../../lib/api/types';
import type { LimitsResp } from '../../../lib/api/types/usage-limits';
import type { UsageStatus } from '../../../lib/api/types/usage';
import { mapLimit } from '../../../lib/poll';
import { loadErrorText } from '../../../lib/loadError';
import { router } from '../../../lib/router.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { notifications } from '../../../lib/stores/notifications.svelte';
import { receipts as loadReceipts } from '../../../lib/receipts/store';
import { receiptScope } from '../../../lib/receipts/send';
import type { Receipt } from '../../../lib/receipts/model';
import { prCandidateRepos, type LocalReviewRawItem, type PrQueueRawItem } from '../boxes/homeBoxesData';
import type { BriefingItem, BriefingReviewScope, BriefingSourceInput } from './prefs';

const MAX_REVIEW_REPOS = 6;
const PR_PAGE_SIZE = 10;

export interface BriefingSnapshots {
  approvals: BriefingSourceInput<McpApproval[]>;
  notices: BriefingSourceInput<Notice[]>;
  scheduled: BriefingSourceInput<ScheduledTask[]>;
  agents: BriefingSourceInput<PersonalAgentListItem[]>;
  reviews: BriefingSourceInput<{ repos: Repo[]; prs: PrQueueRawItem[]; localReviews: LocalReviewRawItem[]; partialDetail?: string; scope?: BriefingReviewScope }>;
  builds: BriefingSourceInput<{ controllers: JenkinsController[]; pins: JenkinsPin[] }>;
  receipts: Receipt[];
  incidents: BriefingSourceInput<K8sMonitorOverviewRow[]>;
  insights: BriefingSourceInput<InsightReport[]>;
  usage: BriefingSourceInput<{ status: UsageStatus | null; limits: LimitsResp | null }>;
}

export function emptySnapshots(): BriefingSnapshots {
  return {
    approvals: { status: 'ok', data: [] },
    notices: { status: 'ok', data: [] },
    scheduled: { status: 'ok', data: [] },
    agents: { status: 'ok', data: [] },
    reviews: { status: 'ok', data: { repos: [], prs: [], localReviews: [] } },
    builds: { status: 'ok', data: { controllers: [], pins: [] } },
    receipts: [],
    incidents: { status: 'ok', data: [] },
    insights: { status: 'ok', data: [] },
    usage: { status: 'ok', data: { status: null, limits: null } },
  };
}

export async function fetchBriefingApprovals(
  wsId: string,
  allowed: boolean,
  prev: McpApproval[],
  signal: AbortSignal,
): Promise<BriefingSourceInput<McpApproval[]>> {
  if (!allowed) return { status: 'disabled', data: [] };
  try {
    const rows = await (mcpCpApi.cpPendingApprovals
      ? mcpCpApi.cpPendingApprovals({ signal })
      : api.bg.get<McpApproval[]>('/mcp/approvals?status=pending', signal));
    return { status: 'ok', data: rows.filter((a) => !a.workspace_id || !wsId || a.workspace_id === wsId), updatedAt: new Date().toISOString() };
  } catch (e) {
    return { status: 'error', data: prev, detail: loadErrorText(e) };
  }
}

export async function fetchBriefingUpdates(): Promise<BriefingSourceInput<Notice[]>> {
  try {
    await notifications.load();
    return notifications.error
      ? { status: 'error', data: [...notifications.notices], detail: notifications.error }
      : { status: 'ok', data: [...notifications.notices], updatedAt: new Date().toISOString() };
  } catch (e) {
    return { status: 'error', data: [...notifications.notices], detail: loadErrorText(e) };
  }
}

export async function fetchBriefingRoutines(
  wsId: string,
  allowed: boolean,
  prevSched: ScheduledTask[],
  prevAgents: PersonalAgentListItem[],
  signal: AbortSignal,
): Promise<{ scheduled: BriefingSourceInput<ScheduledTask[]>; agents: BriefingSourceInput<PersonalAgentListItem[]> }> {
  if (!wsId || !allowed) {
    return { scheduled: { status: 'disabled', data: [] }, agents: { status: 'disabled', data: [] } };
  }
  const [schedRes, agentsRes] = await Promise.allSettled([
    api.bg.get<ScheduledTask[]>(`/workspaces/${encodeURIComponent(wsId)}/scheduled-tasks`, signal),
    api.bg.get<PersonalAgentListItem[]>(`/workspaces/${encodeURIComponent(wsId)}/personal-agents?include_details=true`, signal),
  ]);
  const nowIso = new Date().toISOString();
  return {
    scheduled: schedRes.status === 'fulfilled'
      ? { status: 'ok', data: schedRes.value, updatedAt: nowIso }
      : { status: 'error', data: prevSched, detail: loadErrorText(schedRes.reason) },
    agents: agentsRes.status === 'fulfilled'
      ? { status: 'ok', data: agentsRes.value, updatedAt: nowIso }
      : { status: 'error', data: prevAgents, detail: loadErrorText(agentsRes.reason) },
  };
}

export async function fetchBriefingReviews(
  wsId: string,
  allowed: boolean,
  prev: BriefingSnapshots['reviews']['data'],
  signal: AbortSignal,
  full = false,
  /** Read the local reviews only: the pull requests were read a moment ago. */
  keepPrs = false,
): Promise<BriefingSnapshots['reviews']> {
  if (!wsId || !allowed) return { status: 'disabled', data: { repos: [], prs: [], localReviews: [] } };
  try {
    const [repos, accounts] = await Promise.all([
      api.bg.get<Repo[]>(`/workspaces/${encodeURIComponent(wsId)}/repos`, signal),
      api.bg.get<GitAccount[]>('/git/accounts', signal).catch(() => null),
    ]);
    const scopedRepos = repos.filter((r) => !r.workspace_id || r.workspace_id === wsId);
    const allCandidates = prCandidateRepos(scopedRepos, accounts);
    const candidates = full ? allCandidates : allCandidates.slice(0, MAX_REVIEW_REPOS);
    const localTargets = full ? scopedRepos : scopedRepos.slice(0, MAX_REVIEW_REPOS);
    let failedPrs = keepPrs ? (prev.scope?.failedPrRepos ?? 0) : 0, failedReviews = 0, truncatedPrRepos = keepPrs ? (prev.scope?.truncatedPrRepos ?? 0) : 0;
    const [prSettled, localSettled] = await Promise.all([
      keepPrs ? [prev.prs] : mapLimit(candidates, 2, async (repo): Promise<PrQueueRawItem[]> => {
        try {
          const page = await api.bg.get<PrListResp>(`/repos/${encodeURIComponent(repo.id)}/prs?state=open&page=1&per_page=${PR_PAGE_SIZE}`, signal);
          if (page.items.length >= PR_PAGE_SIZE || Boolean((page as { has_more?: boolean }).has_more)) {
            truncatedPrRepos++;
          }
          return page.items.map((pr) => ({ repo, pr }));
        } catch {
          if (!signal.aborted) failedPrs++;
          return prev.prs.filter((row) => row.repo.id === repo.id);
        }
      }),
      mapLimit(localTargets, 2, async (repo): Promise<LocalReviewRawItem | null> => {
        try {
          const list = await api.bg.get<Review[]>(`/repos/${encodeURIComponent(repo.id)}/local-reviews`, signal);
          const latest = list.find((r) => r.status !== 'cancelled');
          return latest ? { repo, review: latest } : null;
        } catch (e) {
          if (e instanceof ApiError && e.status === 404) return null;
          if (!signal.aborted) failedReviews++;
          return prev.localReviews.find((row) => row.repo.id === repo.id) ?? null;
        }
      }),
    ]);
    const prs = prSettled.flat();
    const localReviews = localSettled.filter((x): x is LocalReviewRawItem => x !== null);
    const scope: BriefingReviewScope = {
      checkedPrRepos: candidates.length,
      totalPrRepos: allCandidates.length,
      checkedLocalRepos: localTargets.length,
      totalLocalRepos: scopedRepos.length,
      truncatedPrRepos,
      failedPrRepos: failedPrs,
      prPageSize: PR_PAGE_SIZE,
    };
    const parts: string[] = [];
    if (candidates.length < allCandidates.length) {
      parts.push(`Checked ${candidates.length} of ${allCandidates.length} repositories for open PRs.`);
    }
    if (localTargets.length < scopedRepos.length) {
      parts.push(`Checked ${localTargets.length} of ${scopedRepos.length} repositories for local reviews.`);
    }
    if (truncatedPrRepos > 0) {
      parts.push(`${truncatedPrRepos} repository PR list(s) hit the ${PR_PAGE_SIZE}-PR limit.`);
    }
    if (failedPrs > 0) parts.push(`${failedPrs} repository PR list(s) couldn’t be reached.`);
    if (failedReviews > 0) parts.push(`${failedReviews} local review check(s) didn’t answer.`);
    const allFailed = candidates.length > 0 && failedPrs >= candidates.length && localReviews.length === 0;
    const hasFailure = failedPrs > 0 || failedReviews > 0;
    const isPartial = candidates.length < allCandidates.length || localTargets.length < scopedRepos.length || truncatedPrRepos > 0;
    const status = allFailed ? 'error' : hasFailure ? 'stale' : isPartial ? 'partial' : 'ok';
    return {
      status,
      data: { repos: scopedRepos, prs, localReviews, partialDetail: parts.join(' ') || undefined, scope },
      detail: parts.join(' ') || undefined,
      updatedAt: new Date().toISOString(),
    };
  } catch (e) {
    return { status: 'error', data: prev, detail: loadErrorText(e) };
  }
}

export async function fetchBriefingBuilds(
  allowed: boolean,
  prev: BriefingSnapshots['builds']['data'],
  signal: AbortSignal,
): Promise<{ builds: BriefingSnapshots['builds']; receipts: Receipt[] }> {
  let receiptRows: Receipt[] = [];
  const rScope = receiptScope();
  if (rScope) {
    try { receiptRows = (await loadReceipts(rScope)).rows; } catch { /* local receipts best-effort */ }
  }
  if (!allowed) return { builds: { status: 'disabled', data: { controllers: [], pins: [] } }, receipts: receiptRows };
  try {
    // Cache-only reads (no refresh=true) — never triggers outbound Jenkins requests.
    const [controllers, pins] = await Promise.all([
      api.bg.get<JenkinsController[]>('/jenkins/controllers', signal),
      api.bg.get<JenkinsPin[]>('/jenkins/pins', signal),
    ]);
    return { builds: { status: 'ok', data: { controllers, pins }, updatedAt: new Date().toISOString() }, receipts: receiptRows };
  } catch (e) {
    return { builds: { status: 'error', data: prev, detail: loadErrorText(e) }, receipts: receiptRows };
  }
}

export async function fetchBriefingIncidents(
  allowed: boolean,
  prev: K8sMonitorOverviewRow[],
  signal: AbortSignal,
): Promise<BriefingSourceInput<K8sMonitorOverviewRow[]>> {
  if (!allowed) return { status: 'disabled', data: [] };
  try {
    const rows = await k8sApi.monitorOverview('24h', signal);
    return { status: 'ok', data: rows, updatedAt: new Date().toISOString() };
  } catch (e) {
    return { status: 'error', data: prev, detail: loadErrorText(e) };
  }
}

export async function fetchBriefingInsights(
  allowed: boolean,
  prev: InsightReport[],
): Promise<BriefingSourceInput<InsightReport[]>> {
  if (!allowed) return { status: 'disabled', data: [] };
  try {
    return { status: 'ok', data: await insightsApi.latestReports(), updatedAt: new Date().toISOString() };
  } catch (e) {
    return { status: 'error', data: prev, detail: loadErrorText(e) };
  }
}

export async function fetchBriefingUsage(
  allowed: boolean,
  prev: BriefingSnapshots['usage']['data'],
  signal: AbortSignal,
): Promise<BriefingSnapshots['usage']> {
  if (!allowed) return { status: 'disabled', data: { status: null, limits: null } };
  // Passive read-only endpoints only — never invokes active provider checks.
  const [statusRes, limitsRes] = await Promise.allSettled([
    api.bg.get<UsageStatus>('/usage/status', signal),
    api.bg.get<LimitsResp>('/usage/limits', signal),
  ]);
  if (statusRes.status === 'rejected' && limitsRes.status === 'rejected') {
    return { status: 'error', data: prev, detail: loadErrorText(limitsRes.reason ?? statusRes.reason) };
  }
  const statusData = statusRes.status === 'fulfilled' ? statusRes.value : null;
  if (limitsRes.status === 'rejected') {
    return { status: 'error', data: { status: statusData, limits: null }, detail: loadErrorText(limitsRes.reason) };
  }
  return { status: 'ok', data: { status: statusData, limits: limitsRes.value }, updatedAt: limitsRes.value.generated_at ?? new Date().toISOString() };
}

export async function openBriefingTarget(
  item: BriefingItem,
  receiptRows: readonly Receipt[],
  stillCurrent: () => boolean,
): Promise<string> {
  const target = item.openTarget;
  try {
    if (target.kind === 'session') { ws.navigateToSession(target.id); return ''; }
    if (target.kind === 'notice') {
      const notice = notifications.notices.find((n) => n.id === target.noticeId);
      if (!notice) return 'This update is no longer available. Refresh the briefing to reconcile.';
      await notifications.runAction(notice);
      return '';
    }
    if (target.kind === 'build') {
      const { jenkinsOpen } = await import('../../../lib/jenkins/jenkinsOpen.svelte');
      jenkinsOpen.select({ controller: target.controller, job: target.job, number: target.build, inspectOnly: true });
      router.go('ci');
      return '';
    }
    if (target.kind === 'receipt') {
      const row = receiptRows.find((r) => r.id === target.receiptId);
      if (!row) return 'This receipt is no longer available in this workspace.';
      const { openReceipt } = await import('../../../lib/receipts/open');
      const ok = await openReceipt(row, stillCurrent);
      return ok ? '' : 'Couldn’t verify that destination. Check your access and try again.';
    }
    router.go(target.route);
    return '';
  } catch (e) {
    return loadErrorText(e);
  }
}
