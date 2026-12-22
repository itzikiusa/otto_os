import { formatDateTime, getCollator, getDateTimeFormat } from '../../../lib/intlCache.ts';
// Pure canonical event model, deduplication, workspace isolation, filtering,
// time-window retention and timezone formatting for the Cross-Tool Work Timeline (X1/X2).
// Free of Svelte / DOM imports so `node --test` exercises every invariant directly.

import { collectWork, type WorkNotice } from '../../../lib/workAttention.ts';
import { describe as describeReceipt, outcomes as receiptOutcomes, verbs as receiptVerbs, type Receipt } from '../../../lib/receipts/model.ts';
import { idleWord } from '../../../lib/status.ts';
import { linkIdentity, type TaskLink, type WorkspaceTask } from '../../../lib/workspaceTasks.ts';
import type { History } from '../../../lib/recentHistory.ts';
import type {
  ActiveWorkflowRun,
  CommitInfo,
  Feature,
  Notice,
  PrSummary,
  Repo,
  Review,
  Session,
  Workflow,
} from '../../../lib/api/types.ts';
import { homeWorkflowRun } from '../homeWorkflowRun.ts';
import { defaultTimezone, isValidTimezone } from '../briefing/prefs.ts';

export interface TimelineScope { user: string; workspace: string }
export type TimelineWindow = '24h' | '7d' | '30d' | 'all';
export type TimelineSourceKind = 'session' | 'conversation' | 'workflow' | 'git' | 'pr' | 'review' | 'task' | 'receipt' | 'notice';
export type TimelineActorKind = 'person' | 'agent' | 'system';
export type TimelineSourceId = 'sessions' | 'workflows' | 'git' | 'prs' | 'notices' | 'receipts';

export interface TimelineSourceStatus {
  id: TimelineSourceId;
  label: string;
  status: 'ok' | 'error' | 'disabled';
  detail?: string;
  /** Something couldn't be read (an `error` can also be a note about limits). */
  failed?: boolean;
}

export type TimelineTarget =
  | { kind: 'session'; id: string }
  | { kind: 'route'; route: string; feature: Feature }
  | { kind: 'task-link'; link: TaskLink; taskName: string }
  | { kind: 'receipt'; receiptId: string; feature: Feature }
  | { kind: 'notice'; noticeId: string; feature: Feature; revision: string };

export interface TimelineEvent {
  /** Durable canonical entity+action identity — prevents duplicate events from repeated notices. */
  id: string;
  workspaceId: string;
  sourceKind: TimelineSourceKind;
  sourceLabel: string;
  action: string;
  title: string;
  detail: string;
  at: number;
  timeLabel?: 'Updated' | 'Started';
  actor: string;
  actorKind: TimelineActorKind;
  repo?: string;
  repoId?: string;
  agent?: string;
  tasks: string[];
  missingSource?: string;
  tone: 'bad' | 'warn' | 'info' | 'ok' | 'neutral';
  target: TimelineTarget;
}

export interface TimelineFilter {
  window: TimelineWindow;
  task: string;
  repo: string;
  person: string;
  agent: string;
  query: string;
}

export interface TimelineCommitRaw { repo: Pick<Repo, 'id' | 'name' | 'workspace_id'>; commit: CommitInfo }
export interface TimelinePrRaw { repo: Pick<Repo, 'id' | 'name' | 'workspace_id'>; pr: PrSummary }
export interface TimelineReviewRaw { repo: Pick<Repo, 'id' | 'name' | 'workspace_id'>; review: Review }

export interface TimelineInput {
  scope: TimelineScope;
  nowMs: number;
  permissions: Partial<Record<Feature, boolean>>;
  sessions: readonly Session[];
  threadIds?: ReadonlySet<string>;
  activeWorkflowRuns: readonly ActiveWorkflowRun[];
  workflows: readonly Workflow[];
  repos: readonly Repo[];
  commits: readonly TimelineCommitRaw[];
  prs: readonly TimelinePrRaw[];
  reviews: readonly TimelineReviewRaw[];
  tasks: readonly WorkspaceTask[];
  history?: History;
  receipts: readonly Receipt[];
  notices: readonly Notice[];
  sources?: readonly TimelineSourceStatus[];
}

export interface TimelineFacets {
  tasks: string[];
  repos: string[];
  persons: string[];
  agents: string[];
}

export interface TimelineBuildResult {
  events: TimelineEvent[];
  facets: TimelineFacets;
  sources: TimelineSourceStatus[];
}

const WINDOW_MS: Record<Exclude<TimelineWindow, 'all'>, number> = {
  '24h': 24 * 60 * 60 * 1000,
  '7d': 7 * 24 * 60 * 60 * 1000,
  '30d': 30 * 24 * 60 * 60 * 1000,
};

export function defaultTimelineFilter(): TimelineFilter {
  return { window: '7d', task: '', repo: '', person: '', agent: '', query: '' };
}

function parseMs(iso: string | number | null | undefined): number {
  if (typeof iso === 'number') return Number.isFinite(iso) ? iso : 0;
  if (!iso) return 0;
  const n = Date.parse(iso);
  return Number.isFinite(n) ? n : 0;
}

const TIMELINE_COLLATOR = typeof Intl !== 'undefined' && typeof Intl.Collator === 'function' ? getCollator() : null;
const compareTimelineText = (a: string, b: string): number =>
  TIMELINE_COLLATOR ? TIMELINE_COLLATOR.compare(a, b) : a < b ? -1 : a > b ? 1 : 0;

function uniq(list: readonly string[]): string[] {
  return [...new Set(list.filter(Boolean))].sort(compareTimelineText);
}

function mergeEvent(map: Map<string, TimelineEvent>, ev: TimelineEvent): void {
  const prev = map.get(ev.id);
  if (!prev) { map.set(ev.id, ev); return; }
  // Durable sources (git/pr/review/session/workflow/receipt) beat ephemeral notice copies;
  // otherwise keep the latest timestamp while merging task links.
  const prevNotice = prev.sourceKind === 'notice';
  const nextNotice = ev.sourceKind === 'notice';
  const takeNew = prevNotice && !nextNotice ? true : !prevNotice && nextNotice ? false : ev.at >= prev.at;
  const base = takeNew ? ev : prev;
  const other = takeNew ? prev : ev;
  map.set(ev.id, {
    ...base,
    tasks: uniq([...base.tasks, ...other.tasks]),
    repo: base.repo ?? other.repo,
    repoId: base.repoId ?? other.repoId,
    agent: base.agent ?? other.agent,
  });
}

function gitIdFromNotice(w: WorkNotice): string | null {
  const route = w.notice.action?.type === 'open_route' ? w.notice.action.route : '';
  const m = /^git\/([\w-]+)\/(pr|review)\/([\w-]+)$/.exec(route);
  return m ? `${m[2]}:${m[1]}:${m[3]}` : null;
}

function taskFeature(link: TaskLink): Feature {
  switch (link.kind) {
    case 'git': return 'git';
    case 'api': return 'api_client';
    case 'product': return 'product';
    case 'ci': return 'ci';
    case 'database': return 'database';
    default: return 'agents';
  }
}

export function buildTimeline(input: TimelineInput): TimelineBuildResult {
  const wsId = input.scope.workspace;
  // A transient identity gap while changing workspaces cannot mean "all".
  if (!wsId || !input.scope.user) return {
    events: [], facets: { agents: [], tasks: [], repos: [], persons: [] }, sources: [],
  };
  const can = (f: Feature) => input.permissions[f] === true;
  const map = new Map<string, TimelineEvent>();

  // Index saved tasks by linked entity so sessions, PRs, commits and stories link back to their task.
  const tasksByEntity = new Map<string, string[]>();
  const linkTask = (entityKey: string, taskName: string) => {
    const list = tasksByEntity.get(entityKey) ?? [];
    if (!list.includes(taskName)) list.push(taskName);
    tasksByEntity.set(entityKey, list);
  };
  const taskVisitAt = new Map<string, number>();
  for (const e of input.history?.entries ?? []) {
    if (e.visit.kind === 'task') {
      taskVisitAt.set(e.visit.uid, Math.max(taskVisitAt.get(e.visit.uid) ?? 0, e.at));
    }
  }

  const scopedRepos = input.repos.filter((r) => r.workspace_id === wsId);
  const repoById = new Map(scopedRepos.map((r) => [r.id, r]));
  const scopedSessions = input.sessions.filter((s) => s.workspace_id === wsId);
  const sessionIds = new Set(scopedSessions.map((s) => s.id));
  const wfById = new Map(input.workflows.filter((w) => w.workspace_id === wsId).map((w) => [w.id, w]));

  for (const task of input.tasks) {
    for (const link of task.links) {
      if (link.kind === 'agents' || link.kind === 'threads') linkTask(`session:${link.id}`, task.name);
      if (link.kind === 'git' && link.tab === 'pr' && link.ref) linkTask(`pr:${link.repo}:${link.ref}`, task.name);
      if (link.kind === 'git' && link.tab === 'review' && link.ref) linkTask(`review:${link.repo}:${link.ref}`, task.name);
    }
  }

  // 1. Sessions & Conversations (Threads)
  if (can('agents')) {
    for (const s of scopedSessions) {
      const isThread = input.threadIds?.has(s.id) || s.meta?.scope === 'threads';
      const at = parseMs(s.last_active_at || s.created_at);
      if (!at) continue;
      const tasks = tasksByEntity.get(`session:${s.id}`) ?? [];
      const status = s.status;
      const action = status === 'reconnectable' ? 'Can reconnect' : s.live === false || status === 'exited' ? 'Stopped' : status === 'working' ? 'Working'
        : status === 'idle' ? (s.waiting ? 'Needs you' : idleWord(s.status_source)) : 'Running';
      mergeEvent(map, {
        id: `session:${s.id}`,
        workspaceId: wsId,
        sourceKind: isThread ? 'conversation' : 'session',
        sourceLabel: isThread ? 'Thread' : 'Agent session',
        action,
        title: s.title || (isThread ? 'Untitled thread' : 'Untitled session'),
        detail: `${s.provider}${s.cwd ? ' · ' + (s.cwd.replace(/\/+$/, '').split('/').pop() || s.cwd) : ''}`,
        at,
        actor: s.provider,
        actorKind: 'agent',
        agent: s.provider,
        tasks,
        tone: action === 'Working' ? 'info' : 'neutral',
        target: isThread
          ? { kind: 'route', route: `threads/${encodeURIComponent(s.id)}`, feature: 'agents' }
          : { kind: 'session', id: s.id },
      });
    }
  }

  // 2. Workflows & active runs
  if (can('workflows')) {
    for (const r of input.activeWorkflowRuns) {
      if (r.workspace_id !== wsId || !wfById.has(r.workflow_id)) continue;
      const at = parseMs(r.started_at);
      if (!at) continue;
      const { waiting, state, word, attention, progress } = homeWorkflowRun(r);
      mergeEvent(map, {
        id: `workflow-run:${r.run_id}`,
        workspaceId: wsId,
        sourceKind: 'workflow',
        sourceLabel: 'Workflow',
        action: waiting ? 'Awaiting approval' : state === 'running' ? 'Running workflow' : word,
        title: r.workflow_name || 'Workflow run',
        detail: [r.current_step, progress].filter(Boolean).join(' · ') || 'Workflow run',
        at,
        actor: 'Workflow engine',
        actorKind: 'system',
        tasks: [],
        tone: attention ? 'warn' : 'info',
        target: { kind: 'route', route: `workflows/${encodeURIComponent(r.workflow_id)}/runs/${encodeURIComponent(r.run_id)}`, feature: 'workflows' },
      });
    }
  }

  // 3. Git commits (strictly workspace repos)
  if (can('git')) {
    // A branch name, a short hash, or the same object in another repo is
    // insufficient evidence. Only tag the exact head reported for a saved PR.
    for (const { repo, pr } of input.prs) {
      if (repo.workspace_id !== wsId || !repoById.has(repo.id)) continue;
      const head = pr.head_sha;
      if (!head || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(head)) continue;
      for (const name of tasksByEntity.get(`pr:${repo.id}:${pr.number}`) ?? []) {
        linkTask(`commit:${repo.id}:${head.toLowerCase()}`, name);
      }
    }
    for (const item of input.commits) {
      if (item.repo.workspace_id !== wsId || !repoById.has(item.repo.id)) continue;
      const at = parseMs(item.commit.date);
      if (!at) continue;
      const author = item.commit.author?.trim() || 'Unknown author';
      mergeEvent(map, {
        id: `commit:${item.repo.id}:${item.commit.sha}`,
        workspaceId: wsId,
        sourceKind: 'git',
        sourceLabel: 'Git commit',
        action: 'Committed',
        title: item.commit.subject || item.commit.short_sha,
        detail: `${item.repo.name} · ${item.commit.short_sha}`,
        at,
        actor: author,
        actorKind: 'person',
        repo: item.repo.name,
        repoId: item.repo.id,
        tasks: tasksByEntity.get(`commit:${item.repo.id}:${item.commit.sha.toLowerCase()}`) ?? [],
        tone: 'neutral',
        target: { kind: 'route', route: `git/${encodeURIComponent(item.repo.id)}/graph`, feature: 'git' },
      });
    }

    // 4. Pull requests
    for (const item of input.prs) {
      if (item.repo.workspace_id !== wsId || !repoById.has(item.repo.id)) continue;
      const opened = parseMs(item.pr.created_at);
      const updated = parseMs(item.pr.updated_at);
      if (!opened && !updated) continue;
      const id = `pr:${item.repo.id}:${item.pr.number}`;
      const state = item.pr.state || 'open';
      const justOpened = state === 'open' && opened > 0 && (!updated || opened === updated);
      const action = state === 'merged' ? 'Merged PR' : state === 'declined' ? 'Closed PR'
        : item.pr.draft ? 'Draft PR' : justOpened ? 'Opened PR' : 'Updated PR';
      const author = item.pr.author?.trim() || 'Unknown author';
      const latest: TimelineEvent = {
        id,
        workspaceId: wsId,
        sourceKind: 'pr',
        sourceLabel: 'Pull request',
        action,
        title: item.pr.title || `PR #${item.pr.number}`,
        detail: [item.repo.name, `#${item.pr.number}`, item.pr.source_branch].filter(Boolean).join(' · '),
        at: justOpened ? opened : updated,
        timeLabel: justOpened ? undefined : 'Updated',
        actor: author,
        actorKind: 'person',
        repo: item.repo.name,
        repoId: item.repo.id,
        tasks: tasksByEntity.get(id) ?? [],
        tone: state === 'merged' ? 'ok' : state === 'declined' ? 'neutral' : 'info',
        target: { kind: 'route', route: `git/${encodeURIComponent(item.repo.id)}/pr/${item.pr.number}`, feature: 'git' },
      };
      mergeEvent(map, latest);
      if (opened && !justOpened && (!updated || opened <= updated)) {
        mergeEvent(map, {
          ...latest, id: `pr-opened:${item.repo.id}:${item.pr.number}`,
          action: 'Opened PR', at: opened, timeLabel: undefined, tone: 'info',
        });
      }
    }

    // 5. Local AI reviews
    for (const item of input.reviews) {
      if (item.repo.workspace_id !== wsId || !repoById.has(item.repo.id)) continue;
      if (item.review.status === 'cancelled' || item.review.repo_id !== item.repo.id) continue;
      const at = parseMs(item.review.created_at);
      if (!at) continue;
      const id = `review:${item.repo.id}:${item.review.id}`;
      mergeEvent(map, {
        id,
        workspaceId: wsId,
        sourceKind: 'review',
        sourceLabel: 'AI review',
        action: item.review.status === 'error' ? 'Review failed' : item.review.status === 'running' ? 'Reviewing'
          : item.review.verdict === 'incomplete' ? 'Review incomplete' : item.review.verdict === 'changes_requested' ? 'Requested changes' : 'Reviewed',
        title: `Review · ${item.repo.name}`,
        detail: item.review.summary_md?.trim() || `Status: ${item.review.status}`,
        at,
        actor: 'Code reviewer',
        timeLabel: 'Started',
        actorKind: 'agent',
        agent: 'Code reviewer',
        repo: item.repo.name,
        repoId: item.repo.id,
        tasks: tasksByEntity.get(id) ?? [],
        tone: item.review.status === 'error' ? 'bad' : item.review.status === 'running' ? 'info'
          : item.review.verdict === 'incomplete' || item.review.verdict === 'changes_requested' ? 'warn' : 'ok',
        target: { kind: 'route', route: `git/${encodeURIComponent(item.repo.id)}/review/${encodeURIComponent(item.review.id)}`, feature: 'git' },
      });
    }
  }

  // 6. Saved workspace tasks (issue/story/file/query/build links — keeps missing sources visible!)
  for (const task of input.tasks) {
    for (const link of task.links) {
      const feature = taskFeature(link);
      if (!can(feature)) continue;
      // Avoid duplicating live sessions or PRs already represented as durable events (their task tag is already attached).
      if ((link.kind === 'agents' || link.kind === 'threads') && map.has(`session:${link.id}`)) continue;
      if (link.kind === 'git' && link.tab === 'pr' && map.has(`pr:${link.repo}:${link.ref}`)) continue;
      if (link.kind === 'git' && link.tab === 'review' && map.has(`review:${link.repo}:${link.ref}`)) continue;
      // Undated saved links stay below dated events. Reopening Home is
      // not a new work event and must not bump a task to the top.
      const at = (link.uid ? taskVisitAt.get(link.uid) : undefined) ?? 0;
      let missingSource: string | undefined;
      if ((link.kind === 'agents' || link.kind === 'threads') && !sessionIds.has(link.id)) {
        missingSource = 'Session was removed or is outside this workspace.';
      } else if (link.kind === 'git' && !repoById.has(link.repo)) {
        missingSource = 'Repository is no longer registered in this workspace.';
      }
      const repoName = link.kind === 'git' ? repoById.get(link.repo)?.name ?? link.path.split('/').pop() : undefined;
      mergeEvent(map, {
        id: `task-link:${linkIdentity(link)}`,
        workspaceId: wsId,
        sourceKind: 'task',
        sourceLabel: link.kind === 'product' ? 'Issue / Story' : link.kind === 'ide' ? 'File' : link.kind === 'ci' ? 'Build' : 'Saved task link',
        action: at ? 'Visited saved link' : 'Linked to task',
        title: link.label,
        detail: missingSource ? `${task.name} · ${missingSource}` : `Task · ${task.name}`,
        at,
        actor: 'You',
        actorKind: 'person',
        repo: repoName,
        repoId: link.kind === 'git' ? link.repo : undefined,
        tasks: [task.name],
        missingSource,
        tone: missingSource ? 'warn' : 'neutral',
        target: { kind: 'task-link', link, taskName: task.name },
      });
    }
  }

  // 7. Action receipts (already scoped to [user, workspace])
  for (const r of input.receipts) {
    const feature: Feature = r.target.kind === 'build' ? 'ci' : r.target.kind === 'jira' ? 'product' : r.target.kind === 'workflow' ? 'workflows' : 'git';
    if (!can(feature)) continue;
    const repo = r.target.kind === 'approve' || r.target.kind === 'decline' || r.target.kind === 'changes' ? repoById.get(r.target.repo)?.name : undefined;
    mergeEvent(map, {
      id: `receipt:${r.id}`,
      workspaceId: wsId,
      sourceKind: 'receipt',
      sourceLabel: 'Action receipt',
      action: receiptVerbs[r.target.kind],
      title: `${receiptVerbs[r.target.kind]} · ${describeReceipt(r)}`,
      detail: receiptOutcomes[r.state],
      at: r.changed || r.at,
      actor: 'You',
      actorKind: 'person',
      repo,
      tasks: [],
      tone: r.state === 'unknown' || r.state === 'pending' ? 'warn' : r.state === 'refused' ? 'bad' : 'ok',
      target: { kind: 'receipt', receiptId: r.id, feature },
    });
  }

  // 8. Work notices (strictly workspace-scoped; dedupes against durable events so repeats never duplicate!)
  for (const w of collectWork([...input.notices]).filter((e) => e.workspace === wsId)) {
    const at = parseMs(w.notice.created_at);
    if (!at) continue;
    const gitId = gitIdFromNotice(w);
    const canonicalId = gitId ?? (w.run ? `workflow-run:${w.run}` : `notice:${w.id}`);
    const feature: Feature = gitId ? 'git' : w.run || w.id.startsWith('automation:') ? 'workflows' : 'agents';
    if (!can(feature)) continue;
    mergeEvent(map, {
      id: canonicalId,
      workspaceId: wsId,
      sourceKind: 'notice',
      sourceLabel: 'Work update',
      action: w.label,
      title: w.notice.title,
      detail: w.notice.body || w.label,
      at,
      actor: 'System',
      actorKind: 'system',
      tasks: tasksByEntity.get(canonicalId) ?? [],
      tone: w.label === 'Failed' ? 'bad' : w.label === 'Finished' ? 'ok' : 'warn',
      target: { kind: 'notice', noticeId: w.notice.id, feature, revision: w.notice.created_at },
    });
  }

  const events = [...map.values()].sort((a, b) => b.at - a.at || compareTimelineText(a.id, b.id));
  const facets: TimelineFacets = {
    tasks: uniq(events.flatMap((e) => e.tasks)),
    repos: uniq(events.map((e) => e.repo ?? '')),
    persons: uniq(events.filter((e) => e.actorKind === 'person').map((e) => e.actor)),
    agents: uniq(events.map((e) => e.agent ?? (e.actorKind === 'agent' ? e.actor : ''))),
  };

  return { events, facets, sources: [...(input.sources ?? [])] };
}

export function filterTimeline(events: readonly TimelineEvent[], filter: TimelineFilter, nowMs: number): TimelineEvent[] {
  const cutoff = filter.window === 'all' ? 0 : nowMs - WINDOW_MS[filter.window];
  const terms = filter.query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return events.filter((ev) => {
    if (ev.at > 0 && cutoff > 0 && ev.at < cutoff) return false;
    if (filter.task && !ev.tasks.includes(filter.task)) return false;
    if (filter.repo && ev.repo !== filter.repo) return false;
    if (filter.person && (ev.actorKind !== 'person' || ev.actor !== filter.person)) return false;
    if (filter.agent && ev.agent !== filter.agent && !(ev.actorKind === 'agent' && ev.actor === filter.agent)) return false;
    if (terms.length > 0) {
      let hay = TIMELINE_HAY_CACHE.get(ev);
      if (hay === undefined) {
        hay = [ev.title, ev.detail, ev.sourceLabel, ev.action, ev.actor, ev.repo, ...ev.tasks].join(' ').toLowerCase();
        TIMELINE_HAY_CACHE.set(ev, hay);
      }
      if (!terms.every((t) => hay.includes(t))) return false;
    }
    return true;
  });
}

const TIMELINE_HAY_CACHE = new WeakMap<TimelineEvent, string>();
const TIMELINE_FMT_CACHE = new Map<string, Intl.DateTimeFormat>();

export function formatTimelineTime(ms: number, timezone = defaultTimezone()): string {
  if (!Number.isFinite(ms) || ms <= 0) return '';
  const tz = isValidTimezone(timezone) ? timezone : 'UTC';
  try {
    let fmt = TIMELINE_FMT_CACHE.get(tz);
    if (!fmt) {
      fmt = getDateTimeFormat(undefined, {
        timeZone: tz,
        month: 'short',
        day: 'numeric',
        hour: '2-digit',
        minute: '2-digit',
      });
      if (TIMELINE_FMT_CACHE.size >= 64) TIMELINE_FMT_CACHE.clear();
      TIMELINE_FMT_CACHE.set(tz, fmt);
    }
    return fmt.format(new Date(ms));
  } catch {
    return formatDateTime(ms);
  }
}
