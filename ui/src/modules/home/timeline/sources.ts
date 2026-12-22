// Read-only on-demand data loaders and safe task/source resumption for WorkTimeline (X1/X2).
// Never mutates remote state, never starts runs, and verifies workspace & access before navigating.

import { api, ApiError } from '../../../lib/api/client';
import type {
  CommitInfo,
  Feature,
  GitAccount,
  PrListResp,
  Repo,
  Review,
  Workflow,
} from '../../../lib/api/types';
import { mapLimit } from '../../../lib/poll';
import { loadErrorText } from '../../../lib/loadError';
import { lightMode, lightRouteAllowed } from '../../../lib/lightMode.svelte';
import { router } from '../../../lib/router.svelte';
import { auth } from '../../../lib/stores/auth.svelte';
import { ws } from '../../../lib/stores/workspace.svelte';
import { notifications } from '../../../lib/stores/notifications.svelte';
import { readTasks, linkIdentity, type TaskScope } from '../../../lib/workspaceTasks';
import { openTaskLink, sameScope } from '../../../shell/taskDestinations';
import { receipts as loadReceipts } from '../../../lib/receipts/store';
import { receiptScope } from '../../../lib/receipts/send';
import type { Receipt } from '../../../lib/receipts/model';
import { prCandidateRepos } from '../boxes/homeBoxesData';
import type {
  TimelineCommitRaw,
  TimelineEvent,
  TimelinePrRaw,
  TimelineReviewRaw,
  TimelineSourceStatus,
} from './model';

const MAX_REPOS = 6;
const COMMIT_LIMIT = 20;
const PR_LIMIT = 15;

export interface TimelineSnapshots {
  workflows: Workflow[];
  repos: Repo[];
  commits: TimelineCommitRaw[];
  prs: TimelinePrRaw[];
  reviews: TimelineReviewRaw[];
  receipts: Receipt[];
  sources: TimelineSourceStatus[];
  /** The repositories couldn't be listed, so no pull request host was asked. */
  prsUnasked?: boolean;
}

export function emptyTimelineSnapshots(): TimelineSnapshots {
  return { workflows: [], repos: [], commits: [], prs: [], reviews: [], receipts: [], sources: [] };
}

export function featureAllowed(feature: Feature): boolean {
  if (!auth.can(feature, 'view')) return false;
  if (lightMode.active) {
    const map: Partial<Record<Feature, string>> = {
      agents: 'agents', git: 'git', workflows: 'workflows', ci: 'ci', product: 'product', database: 'database', api_client: 'api',
    };
    const r = map[feature];
    if (r && !lightRouteAllowed(r)) return false;
  }
  return true;
}

/** `prev`: what is on screen, kept for any part that can't be read now.
 *  `keepPrs`: take the pull requests from it too, without asking their host.
 *  `watch`: have the daemon watch the repositories for changes on disk. */
export async function fetchTimelineData(
  wsId: string,
  signal: AbortSignal,
  prev: TimelineSnapshots = emptyTimelineSnapshots(),
  keepPrs = false,
  watch = true,
): Promise<TimelineSnapshots> {
  const out = emptyTimelineSnapshots();
  if (!wsId) return out;

  const rScope = receiptScope();
  const receiptsTask = rScope
    ? loadReceipts(rScope).then((r) => ({ rows: r.rows, error: undefined }), (err: unknown) => ({ rows: prev.receipts, error: loadErrorText(err) }))
    : Promise.resolve({ rows: [] as Receipt[], error: undefined });

  const workflowsTask = featureAllowed('workflows')
    ? api.bg.get<Workflow[]>(`/workspaces/${encodeURIComponent(wsId)}/workflows`, signal).then(
        (value) => ({ status: 'ok' as const, value }),
        (err: unknown) => ({ status: 'error' as const, detail: loadErrorText(err) }),
      )
    : Promise.resolve({ status: 'disabled' as const });

  const gitTask = featureAllowed('git')
    ? (async () => {
        const [repos, accounts] = await Promise.all([
          api.bg.get<Repo[]>(`/workspaces/${encodeURIComponent(wsId)}/repos`, signal),
          api.bg.get<GitAccount[]>('/git/accounts', signal).catch(() => null),
        ]);
        const scoped = repos.filter((r) => r.workspace_id === wsId);
        const bounded = scoped.slice(0, MAX_REPOS);
        const candidates = prCandidateRepos(scoped, accounts).slice(0, MAX_REPOS);
        // A status read makes the daemon watch the repository for 15 minutes, so
        // a commit made in a terminal is announced (ws.md § repo_status_changed).
        if (watch) void mapLimit(bounded, 2, (repo) => api.bg.get(`/repos/${encodeURIComponent(repo.id)}/status`, signal).catch(() => undefined));
        let commitErrors = 0;
        let prErrors = 0;
        const [commitsList, prsList, reviewsList] = await Promise.all([
          mapLimit(bounded, 2, async (repo): Promise<TimelineCommitRaw[]> => {
            try {
              const rows = await api.bg.get<CommitInfo[]>(`/repos/${encodeURIComponent(repo.id)}/log?limit=${COMMIT_LIMIT}`, signal);
              return rows.map((commit) => ({ repo, commit }));
            } catch {
              if (!signal.aborted) commitErrors++;
              return prev.commits.filter((row) => row.repo.id === repo.id);
            }
          }),
          keepPrs ? [prev.prs] : mapLimit(candidates, 2, async (repo): Promise<TimelinePrRaw[]> => {
            try {
              const page = await api.bg.get<PrListResp>(`/repos/${encodeURIComponent(repo.id)}/prs?state=all&page=1&per_page=${PR_LIMIT}`, signal);
              return page.items.map((pr) => ({ repo, pr }));
            } catch {
              if (!signal.aborted) prErrors++;
              return prev.prs.filter((row) => row.repo.id === repo.id);
            }
          }),
          mapLimit(bounded, 2, async (repo): Promise<TimelineReviewRaw[]> => {
            try {
              const rows = await api.bg.get<Review[]>(`/repos/${encodeURIComponent(repo.id)}/local-reviews`, signal);
              return rows.filter((r) => r.status !== 'cancelled').slice(0, 5).map((review) => ({ repo, review }));
            } catch (e) {
              if (e instanceof ApiError && e.status === 404) return [];
              return prev.reviews.filter((row) => row.repo.id === repo.id);
            }
          }),
        ]);
        const boundedNote = scoped.length > MAX_REPOS
          ? `Showing the first ${MAX_REPOS} of ${scoped.length} workspace repositories. Open Git for all repositories.`
          : undefined;
        const commitDetail = [
          boundedNote,
          commitErrors > 0 ? `${commitErrors} repository commit log(s) couldn’t be read.` : undefined,
        ].filter(Boolean).join(' ') || undefined;
        const prDetail = [
          candidates.length < prCandidateRepos(scoped, accounts).length
            ? `Checked ${candidates.length} of ${prCandidateRepos(scoped, accounts).length} repositories for PRs.`
            : undefined,
          prErrors > 0 ? `${prErrors} repository PR list(s) couldn’t be reached.` : undefined,
        ].filter(Boolean).join(' ') || undefined;
        return {
          status: 'ok' as const,
          repos: scoped,
          commits: commitsList.flat(),
          prs: prsList.flat(),
          reviews: reviewsList.flat(),
          commitDetail,
          prDetail,
          commitErrors,
          prErrors,
        };
      })().catch((err: unknown) => ({ status: 'error' as const, detail: loadErrorText(err) }))
    : Promise.resolve({ status: 'disabled' as const });

  const [receipts, wfRes, gitRes] = await Promise.all([receiptsTask, workflowsTask, gitTask]);
  out.receipts = receipts.rows;
  out.sources.push({ id: 'receipts', label: 'Action receipts', status: receipts.error ? 'error' : 'ok', detail: receipts.error, failed: !!receipts.error });

  out.sources.push({ id: 'sessions', label: 'Sessions & threads', status: featureAllowed('agents') ? 'ok' : 'disabled' });
  if (wfRes.status === 'ok') {
    out.workflows = wfRes.value.filter((w) => w.workspace_id === wsId);
    out.sources.push({ id: 'workflows', label: 'Workflows', status: 'ok' });
  } else {
    if (wfRes.status === 'error') out.workflows = prev.workflows;
    out.sources.push({ id: 'workflows', label: 'Workflows', status: wfRes.status, detail: wfRes.status === 'error' ? wfRes.detail : undefined, failed: wfRes.status === 'error' });
  }

  const keptPrs = keepPrs ? prev.sources.find((s) => s.id === 'prs') : undefined;
  if (gitRes.status === 'ok') {
    out.repos = gitRes.repos;
    out.commits = gitRes.commits;
    out.prs = gitRes.prs;
    out.reviews = gitRes.reviews;
    out.sources.push({ id: 'git', label: 'Git history', status: gitRes.commitDetail ? 'error' : 'ok', detail: gitRes.commitDetail, failed: gitRes.commitErrors > 0 });
    out.sources.push(keptPrs ?? { id: 'prs', label: 'Pull requests', status: gitRes.prDetail ? 'error' : 'ok', detail: gitRes.prDetail, failed: gitRes.prErrors > 0 });
  } else {
    if (gitRes.status === 'error') ({ repos: out.repos, commits: out.commits, prs: out.prs, reviews: out.reviews } = prev);
    const detail = gitRes.status === 'error' ? gitRes.detail : undefined;
    const failed = gitRes.status === 'error';
    out.prsUnasked = failed && !keepPrs;
    out.sources.push({ id: 'git', label: 'Git history', status: gitRes.status, detail, failed });
    out.sources.push(keptPrs ?? { id: 'prs', label: 'Pull requests', status: gitRes.status, detail, failed });
  }

  out.sources.push({ id: 'notices', label: 'Work updates', status: notifications.error ? 'error' : 'ok', detail: notifications.error ?? undefined, failed: !!notifications.error });
  return out;
}

export async function resumeTimelineEvent(
  scope: TaskScope,
  event: TimelineEvent,
  receiptRows: readonly Receipt[],
  stillCurrent: () => boolean,
): Promise<string> {
  if (event.missingSource) return event.missingSource;
  if (!stillCurrent() || !sameScope(scope) || event.workspaceId !== scope.workspace) {
    return 'This event belongs to a different workspace.';
  }
  const target = event.target;
  try {
    if (target.kind === 'session') {
      if (!featureAllowed('agents')) return 'You no longer have access to Agents.';
      const live = ws.getSession(target.id);
      if (!live || live.workspace_id !== scope.workspace) {
        return 'This session is no longer available in this workspace.';
      }
      ws.navigateToSession(target.id);
      return '';
    }
    if (target.kind === 'task-link') {
      if (!sameScope(scope)) return 'Workspace changed while opening this entry.';
      const task = readTasks(scope)?.tasks.find((t) =>
        t.links.some((l) => linkIdentity(l) === linkIdentity(target.link)),
      );
      if (!task) return 'This task link is no longer available.';
      const ok = await openTaskLink(scope, target.link, task.links, stillCurrent);
      return ok ? '' : 'Couldn’t reopen that linked item. It may have moved or your access changed.';
    }
    if (target.kind === 'receipt') {
      if (!featureAllowed(target.feature)) return 'You no longer have access to this destination.';
      const row = receiptRows.find((r) => r.id === target.receiptId);
      if (!row) return 'This receipt is no longer available in this workspace.';
      const { openReceipt } = await import('../../../lib/receipts/open');
      if (!stillCurrent() || !sameScope(scope) || !featureAllowed(target.feature)) return 'Access changed while opening this receipt.';
      const ok = await openReceipt(row, () => stillCurrent() && sameScope(scope) && featureAllowed(target.feature));
      return ok ? '' : 'Couldn’t verify that destination. Check your access and try again.';
    }
    if (target.kind === 'notice') {
      if (!featureAllowed(target.feature)) return 'You no longer have access to this item.';
      const notice = notifications.notices.find((n) => n.id === target.noticeId);
      if (notice?.action?.type !== 'open_route' || notice.action.workspace_id !== scope.workspace ||
          notice.created_at !== target.revision) return 'This update is no longer available.';
      await notifications.runAction(notice);
      return '';
    }
    if (!featureAllowed(target.feature)) return 'You no longer have access to this source.';
    const ok = await router.goChecked(target.route);
    return ok ? '' : 'Navigation was canceled or the route is unavailable.';
  } catch (e) {
    if (e instanceof ApiError && (e.status === 403 || e.status === 404)) {
      return 'This source is missing or your access changed.';
    }
    return loadErrorText(e);
  }
}
