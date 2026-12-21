// Device-only task metadata. Decode by projection, just like task links.
// Tool drafts stay in their owners' private stores. Never accept commands,
// arbitrary routes, query rows or editor text at a serialization boundary.
import { validText, withinTaskRoot } from './taskPaths.ts';

export const tools = ['api', 'database', 'brokers', 'kubernetes'] as const;
export type Tool = typeof tools[number];
export type Target = { tool: Tool; id: string; name: string; environment: string; namespace?: string };
export type Criterion = {
  text: string; code: string; check: string; passed: boolean; pr: string; build: string;
  revision: string; deployed: string; ready: number; total: number;
};
export type RemoteFile = { connection: string; root: string; path: string; line: number; fingerprint: string };
export type TaskDetails = {
  archived?: boolean; issues?: string[]; branch?: string; reason?: string; reminder?: number;
  targets?: Target[]; criteria?: Criterion[]; ssh?: RemoteFile; inspector?: string; detached?: boolean;
};
export type FileMark = { digest: string; context: string };
export type PlanStep = { depth: number; op: string; warning: boolean };
export type PlanMark = { digest: string; nodes: number; engine: string; outline?: PlanStep[] };
// Some engines put identifiers or predicates directly in their operation
// string. Only retain recognized operator names and the presence of a warning.
const ops = new Set([
  'query_block', 'table', 'ALL', 'const', 'system', 'range', 'index', 'index_merge', 'ref', 'eq_ref',
  'Plan', 'Result', 'Hash', 'Hash Join', 'Merge Join', 'Nested Loop', 'Seq Scan', 'Index Scan', 'Index Only Scan',
  'Aggregate', 'Limit', 'Sort', 'Gather', 'Bitmap Heap Scan', 'Bitmap Index Scan', 'Append', 'Filter',
  'ReadFromMergeTree', 'Expression', 'Aggregating', 'Sorting', 'Join', 'Union', 'ReadFromStorage',
  'IXSCAN', 'COLLSCAN', 'FETCH', 'SORT', 'PROJECTION_SIMPLE', 'LIMIT', 'SKIP', 'OR', 'Other',
]);
const maxSteps = 128;
export function cleanOutline(raw: unknown): PlanStep[] | undefined {
  if (!Array.isArray(raw) || raw.length > maxSteps || !raw.length) return;
  const steps: PlanStep[] = [];
  for (const step of raw) {
    if (!step || !ops.has(step.op) || !Number.isInteger(step.depth) || step.depth < 0 ||
        step.depth > (steps.length ? steps[steps.length - 1].depth + 1 : 0)) return;
    steps.push({ depth: step.depth, op: step.op, warning: step.warning === true });
  }
  return steps;
}
type Node = { op: string; warnings?: string[]; children?: Node[] };
export async function planMark(engine: string, root: Node): Promise<PlanMark> {
  const stack = [{ node: root, depth: 0 }];
  const outline: PlanStep[] = [];
  let nodes = 0;
  while (stack.length) {
    const { node, depth } = stack.pop()!;
    nodes++;
    if (nodes <= maxSteps) outline.push({ depth, op: ops.has(node.op) ? node.op : 'Other', warning: !!node.warnings?.length });
    const children = node.children ?? [];
    for (let i = children.length - 1; i >= 0; i--) stack.push({ node: children[i], depth: depth + 1 });
  }
  return { engine, nodes, outline, digest: await hashText(JSON.stringify(root)) };
}
export const identifier = (v: unknown): v is string => typeof v === 'string' && /^[a-zA-Z0-9_-]+$/.test(v);
export const digest = (v: unknown): v is string => typeof v === 'string' && /^[a-f0-9]{64}$/.test(v);
const short = (v: unknown): v is string => validText(v) && v.length <= 512;
const count = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
export const fingerprint = (s: unknown): s is string => typeof s === 'string' && /^SHA256:[A-Za-z0-9+/]{43}=?$/.test(s);
export const issueKeys = (s: string) => [...new Set(s.toUpperCase().match(/\b[A-Z][A-Z0-9_]{0,30}-[1-9]\d*\b/g) ?? [])];
export const revision = (s: string) => /^[0-9a-f]{7,64}$/i.test(s);
export const validBranch = (s: string) => short(s) && !/[\s~^:?*[\\]/.test(s) &&
  !s.includes('..') && !s.includes('@{') && !s.startsWith('-') && !s.endsWith('.') &&
  s.split('/').every(p => p && !p.startsWith('.') && !p.endsWith('.lock'));

function criterion(row: Criterion): Criterion | null {
  if (!row || !short(row.text) || ![row.code, row.pr, row.build].every(x => x === '' || identifier(x)) ||
      row.check !== '' && !short(row.check) || ![row.revision, row.deployed].every(s => s === '' || typeof s === 'string' && revision(s)) ||
      !count(row.ready) || !count(row.total) || row.ready > row.total || typeof row.passed !== 'boolean') return null;
  const { text, code, check, passed, pr, build, revision: sha, deployed, ready, total } = row;
  return { text, code, check, passed, pr, build, revision: sha, deployed, ready, total };
}
export function cleanDetails(raw: TaskDetails): TaskDetails | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const out: TaskDetails = {};
  if (raw.archived === true) out.archived = true;
  if (raw.reason && short(raw.reason)) out.reason = raw.reason;
  if (raw.branch && validBranch(raw.branch)) out.branch = raw.branch;
  if (count(raw.reminder) && raw.reminder < 8640000000000000) out.reminder = raw.reminder;
  if (Array.isArray(raw.issues)) out.issues = issueKeys(raw.issues.filter(short).join(' '));
  if (raw.targets !== undefined) {
    if (!Array.isArray(raw.targets)) return null;
    out.targets = [];
    for (const t of raw.targets) {
      if (!t || !tools.includes(t.tool) || !identifier(t.id) || !short(t.name) || !short(t.environment) ||
          out.targets.some(x => x.tool === t.tool)) return null;
      const { tool, id, name, environment } = t;
      out.targets.push({ tool, id, name, environment, ...(short(t.namespace) ? { namespace: t.namespace } : {}) });
    }
  }
  if (Array.isArray(raw.criteria)) {
    out.criteria = [];
    for (const c of raw.criteria) {
      const clean = criterion(c);
      if (!clean) return null;
      out.criteria.push(clean);
    }
  }
  if (raw.ssh) {
    const { connection, path, root, line, fingerprint: fp } = raw.ssh;
    if (!identifier(connection) || !withinTaskRoot(path, root) || !count(line) || !line || !fingerprint(fp)) return null;
    out.ssh = { connection, path, root, line, fingerprint: fp };
  }
  if (identifier(raw.inspector)) {
    out.inspector = raw.inspector;
    if (raw.detached === true) out.detached = true;
  }
  return out;
}

export function targetChanges(saved: readonly Target[], live: readonly Target[]) {
  return saved.flatMap(expected => {
    const actual = live.find(t => t.tool === expected.tool);
    return actual && actual.id === expected.id && actual.environment === expected.environment &&
      actual.namespace === expected.namespace ? [] : [{ expected, actual }];
  });
}

export function progress(c: Criterion, links: readonly { uid?: string; kind: string; tab?: string }[]) {
  const present = (id: string, kind: string, tab?: string) => links.some(l => id && l.uid === id && l.kind === kind && (!tab || tab === l.tab));
  const checked = !!c.check && c.passed;
  const verified = checked && (present(c.code, 'ide') || present(c.code, 'git', 'graph')) &&
    present(c.pr, 'git', 'pr') && present(c.build, 'ci') && revision(c.revision);
  const deployed = !c.deployed || !c.total ? 'Deployment unknown'
    : !c.revision || c.revision.toLowerCase() !== c.deployed.toLowerCase() ? 'Different revision'
    : !c.ready ? 'No replicas ready' : c.ready < c.total ? 'Partially deployed' : 'Deployed';
  return { checked, verified, deployed };
}

export async function hashText(s: string): Promise<string> {
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(s));
  return [...new Uint8Array(bytes)].map(b => b.toString(16).padStart(2, '0')).join('');
}

// Three normalized lines locate a moved cursor without retaining a source
// snippet. Ambiguity falls back to the saved coordinate, never the first hit.
function context(lines: string[], i: number) {
  return JSON.stringify([lines[i - 1]?.trim(), lines[i]?.trim(), lines[i + 1]?.trim()]);
}
export async function cursorMark(text: string, line: number) {
  return hashText(context(text.split('\n'), line - 1));
}
export async function resolveLine(text: string, line: number, mark: string) {
  const lines = text.split('\n');
  if (await hashText(context(lines, line - 1)) === mark) return line;
  let found = 0;
  const from = Math.max(0, line - 501), to = Math.min(lines.length, line + 500);
  for (let i = from; i < to; i += 32) {
    const matches = await Promise.all(Array.from({ length: Math.min(32, to - i) }, (_, j) => hashText(context(lines, i + j))));
    for (const [j, h] of matches.entries()) {
      if (h !== mark) continue;
      if (found) return line;
      found = i + j + 1;
    }
  }
  return found || line;
}
