// Pure side-effect preflight classifier for Workflow graphs. Identifies
// outward/mutating steps (live product_publish, git_pr, post_review_comments,
// http_request / api_run, prod db_query, db_execute, channel_notify — including loop inner steps) for canvas badges and the
// RunInputPanel "What this run will touch" summary.
import { effectiveRetry } from './retryPolicy.ts';
import type { Connection, WorkflowGraph, WorkflowNode } from '../../lib/api/types';

export interface NodeSideEffect {
  nodeId: string;
  nodeName: string;
  kind: string;
  /** Short quiet badge rendered on the node card (e.g. "Prod DB", "Opens PR"). */
  badge: string;
  /** Plain-language summary rendered in RunInputPanel preflight. */
  summary: string;
  /** True for mutating/irreversible/prod effects; false for informational outward calls. */
  danger: boolean;
  /** Graph-level preflight only. Counts step invocations, before provider fan-out. */
  bound?: OperationBound;
}

type Params = Record<string, unknown>;

const MUTATING_HTTP = new Set(['POST', 'PUT', 'PATCH', 'DELETE']);

function strParam(params: Params | undefined, key: string): string {
  const v = params?.[key];
  return typeof v === 'string' ? v.trim() : '';
}

function urlHost(raw: string): string {
  if (!raw) return '';
  try {
    return new URL(raw).host || '';
  } catch {
    return '';
  }
}

function classifyStep(
  nodeId: string,
  nodeName: string,
  kind: string,
  params: Params | undefined,
  dbConnections?: readonly Connection[],
): NodeSideEffect | null {
  switch (kind) {
    case 'product_publish':
      // dry_run defaults on (ProductPublish.svelte): a preview publishes nothing.
      if (params?.dry_run !== false) return null;
      return {
        nodeId,
        nodeName,
        kind,
        badge: 'Publishes',
        summary: 'Publishes story or artifacts to Jira / Confluence',
        danger: true,
      };
    case 'git_pr':
      return {
        nodeId,
        nodeName,
        kind,
        badge: 'Opens PR',
        summary: 'Pushes and opens or updates a pull request',
        danger: true,
      };
    case 'post_review_comments':
      return {
        nodeId,
        nodeName,
        kind,
        badge: 'Posts comments',
        summary: 'Posts review comments on the pull request',
        danger: true,
      };
    case 'channel_notify': {
      const ch = strParam(params, 'channel');
      const where = ch === 'slack' || ch === 'telegram'
        ? `each enabled ${ch === 'slack' ? 'Slack' : 'Telegram'} integration (origin or default chat)`
        : 'every enabled channel (Slack and Telegram)';
      return {
        nodeId,
        nodeName,
        kind,
        badge: 'Notifies',
        summary: `Posts a message to ${where}`,
        danger: false,
      };
    }
    case 'http_request':
    case 'api_run': {
      const method = (strParam(params, 'method') || 'GET').toUpperCase();
      const host = urlHost(strParam(params, 'url'));
      const saved = strParam(params, 'request_id');
      const danger = MUTATING_HTTP.has(method);
      return {
        nodeId,
        nodeName,
        kind,
        badge: danger ? method : 'HTTP',
        summary: `${method} request to ${saved ? 'saved request ' + saved : host || 'external HTTP endpoint'}`,
        danger,
      };
    }
    case 'db_execute': {
      const conn = dbConnections?.find((c) => c.id === strParam(params, 'connection_id'));
      return {
        nodeId,
        nodeName,
        kind,
        badge: 'Writes DB',
        summary: `Writes to database “${conn?.name || 'a saved connection'}”`,
        danger: true,
      };
    }
    case 'db_query': {
      const connId = strParam(params, 'connection_id');
      if (!dbConnections?.length) {
        return { nodeId, nodeName, kind, badge: 'Reads DB', summary: 'Queries a saved database (environment unknown)', danger: false };
      }
      const conn = dbConnections.find((c) => c.id === connId);
      if (conn?.environment !== 'prod') return null;
      return {
        nodeId,
        nodeName,
        kind,
        badge: 'Prod DB',
        summary: `Queries production database “${conn.name}”`,
        danger: true,
      };
    }
    default:
      return null;
  }
}

/** Classify a single canvas node (including loop inner steps, preferring any
 *  high-severity effect for the card badge). */
export function nodeSideEffect(
  node: WorkflowNode,
  dbConnections?: readonly Connection[],
): NodeSideEffect | null {
  const name = node.name?.trim() || node.kind;
  const params = node.params as Params | undefined;
  if (node.kind === 'loop') {
    const steps = Array.isArray(params?.steps) ? (params.steps as { name?: string; kind?: string; params?: Params }[]) : [];
    const inner = steps
      .map((s, i) => classifyStep(node.id, s?.name?.trim() || `${name} step ${i + 1}`, s?.kind ?? '', s?.params, dbConnections))
      .filter((x): x is NodeSideEffect => x !== null);
    if (inner.length === 0) return null;
    return inner.find((x) => x.danger) ?? inner[0];
  }
  return classifyStep(node.id, name, node.kind, params, dbConnections);
}

export interface OperationBound {
  beforeRetries: number;
  withRetries: number;
  transientCeiling: number;
  loop: boolean;
  // PRs, comments, messages, etc. can fan out to several destinations.
  fanOut: boolean;
}

type InnerStep = Pick<WorkflowNode, 'kind' | 'name' | 'params' | 'retry'>;

/** Match LoopBudget::new, RetryPolicy::clamped and retry_backoff. This is
 * one admission, before any manual budget increases or follow-up runs. */
function operationBound(node: WorkflowNode, step?: InnerStep): OperationBound {
  const params = node.params as Params | null;
  const unsigned = (n: unknown): n is number => typeof n === 'number' && Number.isInteger(n) && n >= 0;
  const cap = unsigned(params?.max_active_s) ? 50 : 10;
  const limit = params?.max_iterations;
  const beforeRetries = step ? Math.min(cap, Math.max(1, unsigned(limit) ? limit : 3)) : 1;
  const attempts = (n: WorkflowNode, transient: boolean) => {
    const extra = effectiveRetry(n).max_attempts;
    return 1 + (unsigned(extra) && extra > 0 ? Math.min(5, Math.max(transient ? 4 : 0, extra)) : 0);
  };
  const total = (transient: boolean) => beforeRetries * attempts(node, transient)
    * (step ? attempts({ ...node, ...step, retry: step.retry }, transient) : 1);
  return {
    beforeRetries, withRetries: total(false), transientCeiling: total(true), loop: !!step,
    fanOut: ['git_pr', 'post_review_comments', 'channel_notify', 'product_publish'].includes((step ?? node).kind),
  };
}

export function describeBound(b: OperationBound, kind?: string): string {
  const unit = kind === 'http_request' || kind === 'api_run' ? 'request' : 'operation';
  const count = b.beforeRetries === 1 ? `1 ${unit}` : `Up to ${b.beforeRetries} ${unit}s before retries`;
  const retry = b.withRetries === b.beforeRetries ? 'no retries'
    : `${b.withRetries} with retries` + (b.transientCeiling > b.withRetries ? `, up to ${b.transientCeiling} for transient errors` : '');
  return `${count} · ${retry}` + (b.fanOut ? ' · total sends unknown (multiple targets possible)' : '');
}

/** Collect every outward/mutating step across a workflow graph (expanding loop
 *  inner steps), sorted with high-severity/prod effects first. */
export function graphSideEffects(
  graph: WorkflowGraph | null | undefined,
  dbConnections?: readonly Connection[],
): NodeSideEffect[] {
  if (!graph?.nodes?.length) return [];
  const out: NodeSideEffect[] = [];
  for (const n of graph.nodes) {
    const name = n.name?.trim() || n.kind;
    const params = n.params as Params | undefined;
    if (n.kind === 'loop') {
      const steps = Array.isArray(params?.steps) ? (params.steps as InnerStep[]) : [];
      for (let i = 0; i < steps.length; i++) {
        const s = steps[i];
        const hit = classifyStep(n.id, `${name} → ${s?.name?.trim() || `step ${i + 1}`}`, s?.kind ?? '', s?.params as Params | undefined, dbConnections);
        if (hit) out.push({ ...hit, bound: operationBound(n, s) });
      }
    } else {
      const hit = classifyStep(n.id, name, n.kind, params, dbConnections);
      if (hit) out.push({ ...hit, bound: operationBound(n) });
    }
  }
  return out.sort((a, b) => Number(b.danger) - Number(a.danger));
}

/** Whether a graph contains any DB step (`db_query` / `db_execute`) (top-level or inside a loop). */
export function graphHasDbQuery(graph: WorkflowGraph | null | undefined): boolean {
  if (!graph?.nodes?.length) return false;
  return graph.nodes.some((n) => {
    if (n.kind === 'db_query' || n.kind === 'db_execute') return true;
    if (n.kind !== 'loop') return false;
    const steps = (n.params as { steps?: { kind?: string }[] } | undefined)?.steps;
    return Array.isArray(steps) && steps.some((s) => s?.kind === 'db_query' || s?.kind === 'db_execute');
  });
}
