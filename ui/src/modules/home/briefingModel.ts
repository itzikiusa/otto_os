import { getCollator } from '../../lib/intlCache.ts';
// Pure composer for the opt-in Home Morning Briefing (X9/X10).
// Re-exports types and prefs from ./briefing/prefs.ts so unit tests and UI share one entry point.

import { collectWork, type WorkNotice } from '../../lib/workAttention.ts';
import { describe as describeReceipt, outcomes as receiptOutcomes, unsettled as receiptUnsettled, verbs as receiptVerbs } from '../../lib/receipts/model.ts';
import type { LimitsResp } from '../../lib/api/types/usage-limits.ts';
import {
  isInQuietHours,
  type BriefingCategory,
  type BriefingInput,
  type BriefingItem,
  type BriefingResult,
  type BriefingSnoozedRow,
  type BriefingSourceState,
  type BriefingSourceStatus,
  type BriefingTone,
} from './briefing/prefs.ts';

export * from './briefing/prefs.ts';

const DAY_MS = 24 * 60 * 60 * 1000;
const BRIEFING_COLLATOR = getCollator();

function briefingPrRoute(repoId: string, prNumber?: number | null): string {
  const rid = encodeURIComponent(repoId);
  return typeof prNumber === 'number' && Number.isFinite(prNumber) && prNumber > 0
    ? `git/${rid}/pr/${Math.trunc(prNumber)}`
    : `git/${rid}/review`;
}

function safeIso(v: string | number | null | undefined): string | undefined {
  if (v === null || v === undefined || v === '') return undefined;
  const dt = new Date(v);
  return Number.isNaN(dt.getTime()) ? undefined : dt.toISOString();
}

function parseMs(iso: string | null | undefined): number {
  if (!iso) return 0;
  const n = Date.parse(iso);
  return Number.isFinite(n) ? n : 0;
}

function isSince(at: string | number | null | undefined, sinceAt: number): boolean {
  const ms = typeof at === 'number' ? at : parseMs(at);
  return ms > 0 && ms > sinceAt;
}

function upsert(map: Map<string, BriefingItem>, item: BriefingItem): void {
  const prev = map.get(item.id);
  if (!prev) { map.set(item.id, item); return; }
  const takeNew = item.priority < prev.priority || (item.priority === prev.priority && parseMs(item.at) > parseMs(prev.at));
  const win = takeNew ? item : prev;
  map.set(item.id, { ...win, sinceLastVisit: prev.sinceLastVisit || item.sinceLastVisit, stale: prev.stale || item.stale });
}

function prKeyFromNotice(notice: WorkNotice): string | null {
  const route = notice.notice.action?.type === 'open_route' ? notice.notice.action.route : '';
  const m = /^git\/([^/]+)\/pr\/(\d+)$/.exec(route);
  if (!m) return null;
  let repo = m[1];
  try { repo = decodeURIComponent(repo); } catch { /* malformed % — keep raw segment */ }
  return `pr:${repo}:${m[2]}`;
}

function scheduledIdFromNotice(notice: WorkNotice): string | null {
  const m = /^automation:scheduled_task:([\w-]+)$/.exec(notice.notice.source_key ?? '');
  return m ? m[1] : null;
}

function formatQuota(acc: LimitsResp['accounts'][number]): { detail: string; badge: string; tone: BriefingTone; actionable: boolean; stale: boolean } {
  if (acc.status === 'unknown') {
    return { detail: acc.reason?.trim() || 'Quota isn’t available for this login.', badge: 'Unavailable', tone: 'warn', actionable: false, stale: false };
  }
  const primary = acc.windows.find((w) => w.active !== false && w.left_percent !== null) ?? acc.windows[0];
  const parts: string[] = [];
  if (acc.limit_reached) parts.push(`Limit reached (${acc.limit_reached})`);
  else if (primary && primary.left_percent !== null) parts.push(`${Math.round(primary.left_percent)}% left · ${primary.name}`);
  else if (acc.credits?.unlimited) parts.push('Unlimited credits');
  else if (acc.credits?.balance) parts.push(`Credits: ${acc.credits.balance}`);
  else parts.push('No active window reading');
  if (acc.status === 'stale') parts.push(acc.reason?.trim() || 'Reading is stale');
  const low = Boolean(acc.limit_reached) || (primary?.left_percent !== null && primary !== undefined && primary.left_percent <= 20);
  if (acc.status === 'stale') return { detail: parts.join(' · '), badge: 'Stale', tone: 'warn', actionable: false, stale: true };
  if (low) return { detail: parts.join(' · '), badge: acc.limit_reached ? 'Exhausted' : 'Low quota', tone: acc.limit_reached ? 'bad' : 'warn', actionable: true, stale: false };
  return { detail: parts.join(' · '), badge: 'Available', tone: 'ok', actionable: false, stale: false };
}

export function composeBriefing(input: BriefingInput): BriefingResult {
  const wsId = input.scope.workspace;
  const nowMs = input.nowMs;
  const sinceAt = input.sinceAt || nowMs - DAY_MS;
  const sharedUntil = input.sharedSnoozeUntil ?? (() => 0);
  const act = new Map<string, BriefingItem>();
  const done = new Map<string, BriefingItem>();
  const usageItems: BriefingItem[] = [];
  const sources: BriefingSourceState[] = [];

  // 1. Approvals + waiting/exited sessions & threads
  sources.push({ id: 'approvals', label: 'Approvals', status: input.approvals.status, detail: input.approvals.detail, updatedAt: input.approvals.updatedAt, retryable: input.approvals.status !== 'disabled' });
  for (const a of input.approvals.data) {
    if ((a.workspace_id && wsId && a.workspace_id !== wsId) || (a.status && a.status !== 'pending')) continue;
    if (a.expires_at && parseMs(a.expires_at) > 0 && parseMs(a.expires_at) <= nowMs) continue;
    upsert(act, {
      id: `approval:${a.id}`, revision: `approval:${a.id}:${a.created_at}`, group: 'actionable', category: 'approval', source: 'approvals',
      title: a.title, detail: a.server_name ? `Pending approval · ${a.server_name}` : 'Pending approval', evidence: a.server_name ? `MCP · ${a.server_name}` : 'MCP approval',
      badge: 'Approval', tone: 'warn', priority: 0, at: a.created_at, sinceLastVisit: isSince(a.created_at, sinceAt), stale: input.approvals.status === 'stale',
      snoozeKey: `approval:${a.id}`, sharedSnooze: true, openTarget: { kind: 'route', route: `mcp/home/${encodeURIComponent(a.id)}` },
    });
  }
  for (const s of input.waitingSessions) {
    if (wsId && s.workspace_id !== wsId) continue;
    upsert(act, {
      id: `session:${s.id}`, revision: `session:${s.id}:${s.last_active_at}:waiting`, group: 'actionable', category: 'waiting', source: 'approvals',
      title: s.title, detail: `Agent (${s.provider}) waiting for your input`, evidence: `Session · ${s.provider}`,
      badge: 'Needs you', tone: 'warn', priority: 1, at: s.last_active_at, sinceLastVisit: isSince(s.last_active_at, sinceAt), stale: false,
      snoozeKey: `session:${s.id}`, sharedSnooze: false, openTarget: { kind: 'session', id: s.id },
    });
  }
  const waitingThreadIds = new Set<string>();
  for (const s of input.waitingThreads) {
    if (wsId && s.workspace_id !== wsId) continue;
    waitingThreadIds.add(s.id);
    upsert(act, {
      id: `thread:${s.id}`, revision: `thread:${s.id}:${s.last_active_at}:waiting`, group: 'actionable', category: 'waiting', source: 'approvals',
      title: s.title, detail: `Thread (${s.provider}) waiting for your input`, evidence: `Thread · ${s.provider}`,
      badge: 'Needs you', tone: 'warn', priority: 1, at: s.last_active_at, sinceLastVisit: isSince(s.last_active_at, sinceAt), stale: false,
      snoozeKey: `thread:${s.id}`, sharedSnooze: false, openTarget: { kind: 'route', route: `threads/${encodeURIComponent(s.id)}` },
    });
  }
  for (const w of input.runtimeWaiting) {
    if (waitingThreadIds.has(w.id)) continue;
    const atIso = safeIso(w.at);
    upsert(act, {
      id: `thread:${w.id}`, revision: `thread:${w.id}:${atIso ?? 'waiting'}`, group: 'actionable', category: 'waiting', source: 'approvals',
      title: w.title || 'A thread', detail: 'Thread waiting for your approval or answer', evidence: 'Thread',
      badge: 'Needs you', tone: 'warn', priority: 1, at: atIso, sinceLastVisit: isSince(w.at, sinceAt), stale: false,
      snoozeKey: `thread:${w.id}`, sharedSnooze: false, openTarget: { kind: 'route', route: `threads/${encodeURIComponent(w.id)}` },
    });
  }
  for (const s of input.exitedSessions) {
    if ((wsId && s.workspace_id !== wsId) || !isSince(s.last_active_at, sinceAt)) continue;
    upsert(done, {
      id: `session:${s.id}`, revision: `session:${s.id}:${s.last_active_at}:exited`, group: 'completed', category: 'completed', source: 'approvals',
      title: s.title, detail: `Finished (${s.provider})`, evidence: `Session · ${s.provider}`,
      badge: 'Completed', tone: 'ok', priority: 5, at: s.last_active_at, sinceLastVisit: true, stale: false,
      snoozeKey: `session:${s.id}`, sharedSnooze: false, openTarget: { kind: 'session', id: s.id },
    });
  }

  // 2. Work updates / notifications + waiting workflows
  sources.push({ id: 'updates', label: 'Work updates', status: input.notices.status, detail: input.notices.detail, updatedAt: input.notices.updatedAt, retryable: input.notices.status !== 'disabled' });
  const activeRunIds = new Set(input.activeWorkflowRuns.map((r) => r.run_id));
  for (const w of collectWork([...input.notices.data]).filter((e) => e.workspace === wsId)) {
    if (w.id.startsWith('approval:')) continue;
    if (w.label === 'Finished') {
      if (w.notice.read && !isSince(w.notice.created_at, sinceAt)) continue;
      upsert(done, {
        id: w.id, revision: w.revision, group: 'completed', category: 'completed', source: 'updates',
        title: w.notice.title, detail: w.notice.body || 'Completed overnight', evidence: 'Work update',
        badge: 'Resolved', tone: 'ok', priority: 5, at: w.notice.created_at, sinceLastVisit: isSince(w.notice.created_at, sinceAt), stale: input.notices.status === 'stale',
        snoozeKey: w.revision, sharedSnooze: true, openTarget: { kind: 'notice', noticeId: w.notice.id },
      });
      continue;
    }
    if (w.notice.read || (w.run && activeRunIds.has(w.run) && w.label !== 'Approval')) continue;
    const prKey = prKeyFromNotice(w);
    const schedId = scheduledIdFromNotice(w);
    const canonicalId = prKey ?? (schedId ? `scheduled:${schedId}` : w.id);
    const category: BriefingCategory = prKey ? 'review' : w.label === 'Failed' ? 'build' : 'routine';
    upsert(act, {
      id: canonicalId, revision: w.revision, group: 'actionable', category, source: 'updates',
      title: w.notice.title, detail: w.notice.body || w.label, evidence: w.label === 'Review' ? 'Review notice' : 'Work update',
      badge: w.label, tone: w.label === 'Failed' ? 'bad' : 'warn', priority: w.label === 'Failed' ? 1 : 2,
      at: w.notice.created_at, sinceLastVisit: isSince(w.notice.created_at, sinceAt), stale: input.notices.status === 'stale',
      snoozeKey: w.revision, sharedSnooze: true, openTarget: { kind: 'notice', noticeId: w.notice.id },
    });
  }
  for (const r of input.activeWorkflowRuns) {
    if (!r.waiting_approval) continue;
    upsert(act, {
      id: `run:${r.run_id}`, revision: `run:${r.run_id}:approval:${r.nodes_done}`, group: 'actionable', category: 'approval', source: 'updates',
      title: r.workflow_name, detail: r.current_step ? `Workflow awaiting approval · ${r.current_step}` : 'Workflow awaiting approval',
      evidence: 'Workflow run', badge: 'Approval', tone: 'warn', priority: 1, at: r.started_at, sinceLastVisit: isSince(r.started_at, sinceAt), stale: false,
      snoozeKey: `run:${r.run_id}`, sharedSnooze: false, openTarget: { kind: 'route', route: `workflows/${encodeURIComponent(r.workflow_id)}/runs/${encodeURIComponent(r.run_id)}` },
    });
  }

  // 3. Routines: Scheduled tasks & Personal agents
  const routineStatus: BriefingSourceStatus =
    input.scheduled.status === 'error' || input.personalAgents.status === 'error' ? 'error'
      : input.scheduled.status === 'stale' || input.personalAgents.status === 'stale' ? 'stale'
        : input.scheduled.status === 'disabled' && input.personalAgents.status === 'disabled' ? 'disabled' : 'ok';
  sources.push({
    id: 'routines', label: 'Routines', status: routineStatus,
    detail: [input.scheduled.detail, input.personalAgents.detail].filter(Boolean).join(' · ') || undefined,
    updatedAt: input.scheduled.updatedAt ?? input.personalAgents.updatedAt, retryable: routineStatus !== 'disabled',
  });
  for (const t of input.scheduled.data) {
    if (wsId && t.workspace_id !== wsId) continue;
    if (t.last_status === 'error') {
      upsert(act, {
        id: `scheduled:${t.id}`, revision: `scheduled:${t.id}:${t.last_run_at ?? t.updated_at}:error`, group: 'actionable', category: 'routine', source: 'routines',
        title: t.name, detail: 'Scheduled task last run failed', evidence: 'Scheduled task', badge: 'Failed', tone: 'bad', priority: 1,
        at: t.last_run_at ?? t.updated_at, sinceLastVisit: isSince(t.last_run_at ?? t.updated_at, sinceAt), stale: input.scheduled.status === 'stale',
        snoozeKey: `scheduled:${t.id}`, sharedSnooze: false, openTarget: { kind: 'route', route: `scheduled-tasks/${encodeURIComponent(t.id)}` },
      });
    } else if (t.last_status === 'ok' && isSince(t.last_run_at, sinceAt)) {
      upsert(done, {
        id: `scheduled:${t.id}`, revision: `scheduled:${t.id}:${t.last_run_at ?? ''}:ok`, group: 'completed', category: 'completed', source: 'routines',
        title: t.name, detail: 'Scheduled task succeeded since last visit', evidence: 'Scheduled task', badge: 'Completed', tone: 'ok', priority: 5,
        at: t.last_run_at ?? undefined, sinceLastVisit: true, stale: false, snoozeKey: `scheduled:${t.id}`, sharedSnooze: false,
        openTarget: { kind: 'route', route: `scheduled-tasks/${encodeURIComponent(t.id)}` },
      });
    }
  }
  for (const agent of input.personalAgents.data) {
    if ((wsId && agent.workspace_id !== wsId) || !agent.enabled) continue;
    for (const sched of agent.schedules ?? []) {
      if (!sched.enabled || !isSince(sched.last_run_at, sinceAt)) continue;
      upsert(done, {
        id: `routine:${agent.id}:${sched.id}`, revision: `routine:${agent.id}:${sched.id}:${sched.last_run_at ?? ''}`, group: 'completed', category: 'completed', source: 'routines',
        title: `${agent.name} routine`, detail: sched.directive?.trim() || 'Personal-agent routine ran since last visit', evidence: `Personal agent · ${agent.name}`,
        badge: 'Routine ran', tone: 'ok', priority: 5, at: sched.last_run_at ?? undefined, sinceLastVisit: true, stale: false,
        snoozeKey: `routine:${agent.id}:${sched.id}`, sharedSnooze: false, openTarget: { kind: 'route', route: 'scheduled-tasks' },
      });
    }
  }

  // 4. Ready PRs & Reviews
  const reviewScope = input.reviews.data.scope;
  const reviewSampled = Boolean(
    reviewScope && (
      reviewScope.checkedPrRepos < reviewScope.totalPrRepos ||
      reviewScope.checkedLocalRepos < reviewScope.totalLocalRepos ||
      reviewScope.truncatedPrRepos > 0
    ),
  );
  const sampledNote = (() => {
    if (!reviewScope) return undefined;
    const p: string[] = [];
    if (reviewScope.checkedPrRepos < reviewScope.totalPrRepos) {
      p.push(`Checked ${reviewScope.checkedPrRepos} of ${reviewScope.totalPrRepos} repositories for open PRs.`);
    }
    if (reviewScope.checkedLocalRepos < reviewScope.totalLocalRepos) {
      p.push(`Checked ${reviewScope.checkedLocalRepos} of ${reviewScope.totalLocalRepos} repositories for local reviews.`);
    }
    if (reviewScope.truncatedPrRepos > 0) {
      p.push(`${reviewScope.truncatedPrRepos} repository PR list(s) hit the ${reviewScope.prPageSize}-PR limit.`);
    }
    return p.join(' ') || undefined;
  })();
  const reviewStatus: BriefingSourceStatus =
    input.reviews.status === 'ok' && reviewSampled ? 'partial'
      : input.reviews.status === 'ok' && input.reviews.data.partialDetail ? 'stale'
        : input.reviews.status;
  sources.push({
    id: 'reviews',
    label: 'Pull requests & reviews',
    status: reviewStatus,
    detail: input.reviews.detail ?? input.reviews.data.partialDetail ?? sampledNote,
    updatedAt: input.reviews.updatedAt,
    retryable: reviewStatus !== 'disabled',
  });
  const allowedRepos = new Set(input.reviews.data.repos.filter((r) => !wsId || !r.workspace_id || r.workspace_id === wsId).map((r) => r.id));
  for (const item of input.reviews.data.prs) {
    if ((allowedRepos.size > 0 && !allowedRepos.has(item.repo.id)) || (item.pr.state && item.pr.state !== 'open')) continue;
    const rev = item.review ?? null;
    const changes = rev?.verdict === 'changes_requested' || item.pr.review?.status === 'changes_requested' || (rev?.blocker_count ?? 0) > 0;
    const approved = rev?.verdict === 'approved' || item.pr.review?.status === 'approved';
    const at = item.pr.updated_at || rev?.created_at || '';
    const detail = [item.repo.name, `#${item.pr.number}`, item.pr.author || item.pr.source_branch].filter(Boolean).join(' · ');
    if (changes || rev?.status === 'error' || (!item.pr.draft && !approved)) {
      upsert(act, {
        id: `pr:${item.repo.id}:${item.pr.number}`, revision: `pr:${item.repo.id}:${item.pr.number}:${at}:${rev?.status ?? item.pr.review?.status ?? 'open'}`,
        group: 'actionable', category: 'review', source: 'reviews', title: item.pr.title || `PR #${item.pr.number}`, detail,
        evidence: `Git · ${item.repo.name} #${item.pr.number}`, badge: rev?.status === 'error' ? 'Review failed' : changes ? 'Changes requested' : 'Ready PR',
        tone: rev?.status === 'error' ? 'bad' : changes ? 'warn' : 'info', priority: rev?.status === 'error' || changes ? 1 : 2,
        at: at || undefined, sinceLastVisit: isSince(at, sinceAt), stale: reviewStatus === 'stale',
        snoozeKey: `pr:${item.repo.id}:${item.pr.number}`, sharedSnooze: false, openTarget: { kind: 'route', route: briefingPrRoute(item.repo.id, item.pr.number) },
      });
    } else if (approved && isSince(at, sinceAt)) {
      upsert(done, {
        id: `pr:${item.repo.id}:${item.pr.number}`, revision: `pr:${item.repo.id}:${item.pr.number}:${at}:approved`,
        group: 'completed', category: 'completed', source: 'reviews', title: item.pr.title || `PR #${item.pr.number}`, detail: `${detail} · Approved`,
        evidence: `Git · ${item.repo.name} #${item.pr.number}`, badge: 'Approved', tone: 'ok', priority: 5,
        at: at || undefined, sinceLastVisit: true, stale: false, snoozeKey: `pr:${item.repo.id}:${item.pr.number}`, sharedSnooze: false,
        openTarget: { kind: 'route', route: briefingPrRoute(item.repo.id, item.pr.number) },
      });
    }
  }
  for (const item of input.reviews.data.localReviews) {
    if (allowedRepos.size > 0 && !allowedRepos.has(item.repo.id)) continue;
    const rev = item.review;
    if (rev.status === 'cancelled') continue;
    const at = rev.created_at || '';
    const hasBlockers = rev.verdict === 'changes_requested' || (rev.blocker_count ?? 0) > 0;
    if (rev.status === 'error' || hasBlockers) {
      upsert(act, {
        id: `local-review:${item.repo.id}:${rev.id}`, revision: `local-review:${rev.id}:${rev.status}:${rev.blocker_count ?? 0}`,
        group: 'actionable', category: 'review', source: 'reviews', title: `Local review · ${item.repo.name}`,
        detail: rev.summary_md?.trim() || (rev.status === 'error' ? 'Review failed' : 'Review reported blockers'),
        evidence: `Git · ${item.repo.name}`, badge: rev.status === 'error' ? 'Review failed' : 'Blockers',
        tone: rev.status === 'error' ? 'bad' : 'warn', priority: 2, at: at || undefined, sinceLastVisit: isSince(at, sinceAt),
        stale: reviewStatus === 'stale', snoozeKey: `local-review:${item.repo.id}:${rev.id}`, sharedSnooze: false, openTarget: { kind: 'route', route: briefingPrRoute(item.repo.id) },
      });
    } else if (rev.status === 'done' && isSince(at, sinceAt)) {
      upsert(done, {
        id: `local-review:${item.repo.id}:${rev.id}`, revision: `local-review:${rev.id}:done`, group: 'completed', category: 'completed', source: 'reviews',
        title: `Local review · ${item.repo.name}`, detail: rev.summary_md?.trim() || 'Review completed', evidence: `Git · ${item.repo.name}`,
        badge: 'Reviewed', tone: 'ok', priority: 5, at: at || undefined, sinceLastVisit: true, stale: false,
        snoozeKey: `local-review:${item.repo.id}:${rev.id}`, sharedSnooze: false, openTarget: { kind: 'route', route: briefingPrRoute(item.repo.id) },
      });
    }
  }

  // 5. Cached Jenkins builds & local Action receipts
  const allowedCtrls = new Set(input.builds.data.controllers.filter((c) => !c.workspace_id || !wsId || c.workspace_id === wsId).map((c) => c.id));
  const ctrlKnown = input.builds.data.controllers.length > 0;
  let stalePins = 0;
  for (const pin of input.builds.data.pins) {
    if (ctrlKnown && !allowedCtrls.has(pin.controller_id)) continue;
    if (pin.refresh_error) stalePins++;
    const build = pin.last_build;
    if (!build) continue;
    const atIso = safeIso(build.timestamp);
    const result = (build.result ?? '').toUpperCase();
    if (result === 'FAILURE' || result === 'UNSTABLE' || result === 'ABORTED') {
      upsert(act, {
        id: `build:${pin.controller_id}:${pin.job}`, revision: `build:${pin.controller_id}:${pin.job}:${build.number}:${result}`,
        group: 'actionable', category: 'build', source: 'builds', title: `${pin.job} #${build.number}`,
        detail: `${pin.controller_name} · ${result.toLowerCase()}${pin.refresh_error ? ' · cached snapshot' : ''}`, evidence: `CI · ${pin.controller_name}`,
        badge: result === 'FAILURE' ? 'Failed build' : result === 'UNSTABLE' ? 'Unstable build' : 'Aborted build',
        tone: result === 'FAILURE' ? 'bad' : 'warn', priority: result === 'FAILURE' ? 1 : 2, at: atIso,
        sinceLastVisit: isSince(build.timestamp, sinceAt), stale: Boolean(pin.refresh_error) || input.builds.status === 'stale',
        snoozeKey: `build:${pin.controller_id}:${pin.job}`, sharedSnooze: false,
        openTarget: { kind: 'build', controller: pin.controller_id, job: pin.job, build: build.number },
      });
    } else if (result === 'SUCCESS' && isSince(build.timestamp, sinceAt)) {
      upsert(done, {
        id: `build:${pin.controller_id}:${pin.job}`, revision: `build:${pin.controller_id}:${pin.job}:${build.number}:SUCCESS`,
        group: 'completed', category: 'completed', source: 'builds', title: `${pin.job} #${build.number}`, detail: `${pin.controller_name} · passed`,
        evidence: `CI · ${pin.controller_name}`, badge: 'Passed', tone: 'ok', priority: 5, at: atIso, sinceLastVisit: true, stale: Boolean(pin.refresh_error),
        snoozeKey: `build:${pin.controller_id}:${pin.job}`, sharedSnooze: false, openTarget: { kind: 'build', controller: pin.controller_id, job: pin.job, build: build.number },
      });
    }
  }
  const buildsStatus: BriefingSourceStatus = input.builds.status === 'ok' && stalePins > 0 ? 'stale' : input.builds.status;
  sources.push({ id: 'builds', label: 'Builds & receipts', status: buildsStatus, detail: input.builds.detail ?? (stalePins > 0 ? `${stalePins} pinned job snapshot(s) are stale.` : undefined), updatedAt: input.builds.updatedAt, retryable: buildsStatus !== 'disabled' });
  for (const r of input.receipts) {
    const atIso = safeIso(r.changed || r.at);
    if (receiptUnsettled(r)) {
      upsert(act, {
        id: `receipt:${r.id}`, revision: `receipt:${r.id}:${r.state}:${r.changed}`, group: 'actionable', category: 'receipt', source: 'builds',
        title: `${receiptVerbs[r.target.kind]} · ${describeReceipt(r)}`, detail: `${receiptOutcomes[r.state]} — verify before retrying`,
        evidence: 'Action receipt', badge: 'Check outcome', tone: 'warn', priority: 1, at: atIso, sinceLastVisit: isSince(r.changed || r.at, sinceAt),
        stale: false, snoozeKey: `receipt:${r.id}`, sharedSnooze: false, openTarget: { kind: 'receipt', receiptId: r.id },
      });
    } else if (isSince(r.changed || r.at, sinceAt)) {
      upsert(done, {
        id: `receipt:${r.id}`, revision: `receipt:${r.id}:${r.state}:${r.changed}`, group: 'completed', category: 'completed', source: 'builds',
        title: `${receiptVerbs[r.target.kind]} · ${describeReceipt(r)}`, detail: receiptOutcomes[r.state],
        evidence: 'Action receipt', badge: 'Settled', tone: 'ok', priority: 5, at: atIso, sinceLastVisit: true, stale: false,
        snoozeKey: `receipt:${r.id}`, sharedSnooze: false, openTarget: { kind: 'receipt', receiptId: r.id },
      });
    }
  }

  // 6. Incidents (Kubernetes monitor overview)
  let staleClusters = 0;
  for (const row of input.incidents.data) {
    if (row.restricted) continue;
    const hasErr = Boolean(row.status?.last_error);
    if (hasErr) staleClusters++;
    if (!(row.health === 'incident' || row.health === 'degraded' || row.pods.crashloop > 0 || row.pods.failed > 0)) continue;
    const parts: string[] = [row.cluster.environment];
    if (row.pods.crashloop > 0) parts.push(`${row.pods.crashloop} crashloop`);
    if (row.pods.failed > 0) parts.push(`${row.pods.failed} failed pods`);
    if (row.err_pct > 0) parts.push(`${row.err_pct.toFixed(1)}% err`);
    if (hasErr) parts.push('collector error');
    const at = row.status?.last_cycle_at ?? row.status?.last_ok_at ?? undefined;
    upsert(act, {
      id: `incident:${row.cluster.id}`, revision: `incident:${row.cluster.id}:${row.health}:${row.pods.crashloop}:${row.pods.failed}:${at ?? ''}`,
      group: 'actionable', category: 'incident', source: 'incidents', title: row.cluster.name, detail: parts.join(' · '),
      evidence: `Kubernetes · ${row.cluster.environment}`, badge: row.health === 'incident' ? 'Incident' : 'Degraded',
      tone: row.health === 'incident' ? 'bad' : 'warn', priority: row.health === 'incident' ? 0 : 2, at, sinceLastVisit: isSince(at, sinceAt),
      stale: hasErr || input.incidents.status === 'stale', snoozeKey: `incident:${row.cluster.id}`, sharedSnooze: false,
      openTarget: { kind: 'route', route: `kubernetes/${encodeURIComponent(row.cluster.id)}` },
    });
  }
  const incStatus: BriefingSourceStatus = input.incidents.status === 'ok' && staleClusters > 0 ? 'stale' : input.incidents.status;
  sources.push({ id: 'incidents', label: 'Incidents', status: incStatus, detail: input.incidents.detail ?? (staleClusters > 0 ? `${staleClusters} cluster collector(s) reported an error.` : undefined), updatedAt: input.incidents.updatedAt, retryable: incStatus !== 'disabled' });

  // 7. Saved Insights reports
  sources.push({ id: 'insights', label: 'Insights', status: input.insights.status, detail: input.insights.detail, updatedAt: input.insights.updatedAt, retryable: input.insights.status !== 'disabled' });
  for (const r of input.insights.data.slice(0, 3)) {
    const id = `insight:${r.kind}:${r.period_start}:${r.period_end}`;
    const recent = isSince(r.created_at, sinceAt);
    upsert(done, {
      id, revision: `${id}:${r.created_at}`, group: 'completed', category: 'insight', source: 'insights',
      title: `${r.kind.charAt(0).toUpperCase() + r.kind.slice(1)} insight report`, detail: r.summary?.trim() || `${r.period_start} – ${r.period_end}`,
      evidence: 'Insights · Account', badge: recent ? 'New report' : 'Saved report', tone: 'info', priority: 4, at: r.created_at,
      sinceLastVisit: recent, stale: input.insights.status === 'stale', snoozeKey: id, sharedSnooze: false,
      openTarget: { kind: 'route', route: `insights/r/${r.kind}/${r.period_start}/${r.period_end}` },
    });
  }

  // 8. Remaining usage & quota
  let usageStatusOut: BriefingSourceStatus = input.usage.status;
  let usageDetailOut = input.usage.detail;
  const uStat = input.usage.data.status;
  const uLim = input.usage.data.limits;
  if (input.usage.status !== 'disabled') {
    if (input.usage.status === 'error') {
      usageItems.push({
        id: 'usage:error', revision: 'usage:error', group: 'usage', category: 'usage', source: 'usage',
        title: 'Remaining usage unavailable', detail: input.usage.detail || 'Couldn’t check provider quota.',
        evidence: 'Usage · Account', badge: 'Unavailable', tone: 'warn', priority: 3, sinceLastVisit: false, stale: false,
        snoozeKey: 'usage:error', sharedSnooze: false, openTarget: { kind: 'route', route: 'usage' },
      });
    } else {
      const accounts = uLim?.accounts ?? [];
      const engineOff = uStat !== null && !uStat.available;
      if (engineOff) {
        usageStatusOut = uStat.outage_since ? 'stale' : 'unavailable';
        usageDetailOut = uStat.outage_since ? 'Usage database is recovering; totals may be incomplete.' : 'Usage engine is off on this device.';
      }
      if (accounts.length === 0) {
        if (usageStatusOut === 'ok') usageStatusOut = 'unavailable';
        usageDetailOut = usageDetailOut || 'No remaining-quota readings are available yet.';
        usageItems.push({
          id: 'usage:unavailable', revision: 'usage:unavailable', group: 'usage', category: 'usage', source: 'usage',
          title: engineOff ? 'Usage engine is off' : 'Quota readings unavailable', detail: usageDetailOut,
          evidence: 'Usage · Account', badge: 'Unavailable', tone: 'warn', priority: 3, sinceLastVisit: false, stale: Boolean(uStat?.outage_since),
          snoozeKey: 'usage:unavailable', sharedSnooze: false, openTarget: { kind: 'route', route: 'usage' },
        });
      } else {
        let hasStale = false, hasUnknown = false;
        for (const acc of accounts) {
          const q = formatQuota(acc);
          if (acc.status === 'stale') hasStale = true;
          if (acc.status === 'unknown') hasUnknown = true;
          const item: BriefingItem = {
            id: `usage:${acc.key}`, revision: `usage:${acc.key}:${acc.status}:${acc.taken_at ?? 'none'}:${acc.limit_reached ?? ''}`,
            group: 'usage', category: 'usage', source: 'usage', title: `${acc.label || acc.provider}${acc.plan ? ` (${acc.plan})` : ''}`,
            detail: q.detail, evidence: `Usage · ${acc.provider}`, badge: q.badge, tone: q.tone, priority: q.actionable ? 1 : 3,
            at: acc.taken_at ?? uLim?.generated_at, sinceLastVisit: isSince(acc.taken_at, sinceAt), stale: q.stale,
            snoozeKey: `usage:${acc.key}`, sharedSnooze: false, openTarget: { kind: 'route', route: 'usage' },
          };
          usageItems.push(item);
          if (q.actionable) upsert(act, { ...item, group: 'actionable' });
        }
        if (usageStatusOut === 'ok') {
          if (hasUnknown) { usageStatusOut = 'unavailable'; usageDetailOut = 'One or more provider quotas are unavailable.'; }
          else if (hasStale) { usageStatusOut = 'stale'; usageDetailOut = 'One or more provider quota readings are stale.'; }
        }
      }
    }
  }
  sources.push({ id: 'usage', label: 'Usage & quota', status: usageStatusOut, detail: usageDetailOut, updatedAt: uLim?.generated_at ?? input.usage.updatedAt, retryable: usageStatusOut !== 'disabled' });

  // Partition actionable items into active, snoozed, and dismissed (revision-scoped)
  const actionable: BriefingItem[] = [];
  const snoozed: BriefingSnoozedRow[] = [];
  const dismissed: BriefingItem[] = [];
  for (const item of act.values()) {
    const sharedEnd = item.sharedSnooze ? sharedUntil(item.snoozeKey) : 0;
    const local = input.prefs.snoozed[item.id];
    const localEnd = local && local.revision === item.revision && local.until > nowMs ? local.until : 0;
    const snoozeEnd = Math.max(sharedEnd, localEnd);
    if (snoozeEnd > nowMs) { snoozed.push({ item, until: snoozeEnd }); continue; }
    if (input.prefs.dismissed[item.id] === item.revision) { dismissed.push(item); continue; }
    actionable.push(item);
  }
  const msCache = new Map<string, number>();
  const atMs = (at: string | undefined): number => {
    if (!at) return 0;
    let v = msCache.get(at);
    if (v === undefined) { v = parseMs(at); msCache.set(at, v); }
    return v;
  };
  const byOrder = (a: BriefingItem, b: BriefingItem) => a.priority - b.priority || atMs(b.at) - atMs(a.at) || BRIEFING_COLLATOR.compare(a.id, b.id);
  actionable.sort(byOrder);
  snoozed.sort((a, b) => a.until - b.until || BRIEFING_COLLATOR.compare(a.item.id, b.item.id));
  dismissed.sort(byOrder);
  const completed = [...done.values()].sort((a, b) => atMs(b.at) - atMs(a.at) || BRIEFING_COLLATOR.compare(a.id, b.id));

  const hasDegradedSource = sources.some((s) => s.status === 'error' || s.status === 'unavailable' || s.status === 'stale' || s.status === 'partial');
  const cleanSlate = actionable.length === 0 && !hasDegradedSource && sources.some((s) => s.status === 'ok');
  const sinceLastVisitCount = actionable.filter((i) => i.sinceLastVisit).length + completed.filter((i) => i.sinceLastVisit).length;

  return { actionable, completed, usage: usageItems, snoozed, dismissed, sources, hasDegradedSource, cleanSlate, inQuietHours: isInQuietHours(nowMs, input.prefs), sinceLastVisitCount };
}

export function compactBriefing(briefing: BriefingResult, completed = briefing.completed) {
  return {
    changes: [...briefing.actionable, ...completed].filter(item => item.sinceLastVisit),
    hideSources: briefing.sources.every(source => source.status === 'ok' || source.status === 'disabled'),
  };
}
