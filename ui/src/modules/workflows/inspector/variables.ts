import type { ApiRequest, WorkflowGraph, WorkflowNode } from '../../../lib/api/types';
import { ancestors } from '../editor/stepRules.ts';
import { startFields } from '../runs/startForm.ts';
import { safeJsonParse } from '../../../lib/safeJson.ts';

type Fields = Record<string, unknown>;
export const fieldsOf = (v: unknown): Fields => v && typeof v === 'object' && !Array.isArray(v) ? v as Fields : {};
export const bodyLabel = (mode: string) => ({
  none: 'No body', raw: 'Raw text', json: 'JSON body', form: 'Form data', multipart: 'Multipart form', graphql: 'GraphQL',
} as Record<string, string>)[mode] ?? 'Unknown mode';
export const modes = ['none', 'raw', 'json', 'form', 'multipart', 'graphql'];

export function choices(graph: WorkflowGraph, node: WorkflowNode) {
  const trigger = graph.nodes.find(n => n.kind === 'manual_trigger');
  const before = ancestors(graph, node.id);
  return [
    ...startFields(trigger?.params).map(f => ({ path: 'input.' + f.key, hint: f.label })),
    ...graph.nodes.filter(n => before.has(n.id) && n.kind !== 'manual_trigger').map(n => ({
      path: 'steps.' + n.id + '.output' + (n.kind === 'agent_prompt' ? '.reply' : ''),
      hint: n.name || n.id,
    })),
  ];
}

export interface RequestMeta {
  id: string;
  name: string;
  method: string;
  updated: string;
  mode: string;
  target: string;
  issue: string;
}

export function visibleTarget(url: string) {
  return url.split(/[?#]/, 1)[0].replace(/^(https?:\/\/)[^/]*@/i, '$1');
}

/** Keep credentials, scripts and the body out of the workflow and previews. */
export function requestMeta(row: ApiRequest, wsId: string): RequestMeta {
  if (row.workspace_id !== wsId) throw new Error('Choose a request from this workspace.');
  const extras = row.extras;
  let issue = '';
  if (fieldsOf(extras).agent) issue = 'Choose a human-reviewed request.';
  else if (extras?.transport && extras.transport !== 'http') issue = 'Only HTTP requests can run here.';
  else if (extras?.scripts?.pre?.trim() || extras?.scripts?.post?.trim()) issue = 'Request scripts cannot run here. Choose a request without scripts.';
  else if (!modes.includes(row.body_mode)) issue = 'Choose a supported HTTP body mode.';
  else if (row.body_mode === 'graphql' && extras?.graphql_variables?.trim()) {
    const vars = safeJsonParse<unknown>(extras.graphql_variables, null);
    if (!vars || typeof vars !== 'object' || Array.isArray(vars)) issue = 'Fix the GraphQL variables in API Client.';
  }
  return { id: row.id, name: row.name, method: row.method, updated: row.updated_at,
    mode: row.body_mode, target: visibleTarget(row.url), issue };
}

const slot = (part: string) => /^(?:\{\{([\w.-]+)\}\}|:([\w.-]+))$/.exec(part)?.slice(1).find(Boolean);

function splitTarget(url: string) {
  const target = visibleTarget(url);
  const start = target.indexOf('/', target.includes('://') ? target.indexOf('://') + 3 : 0);
  return start < 0 ? [target] : [target.slice(0, start), ...target.slice(start + 1).split('/')];
}
export function slots(url: string): string[] {
  return [...new Set(splitTarget(url).slice(1).flatMap(s => slot(s) || []))];
}
export function pathBindings(node: WorkflowNode): Record<string, string> {
  return Object.fromEntries(Object.entries(fieldsOf(fieldsOf(node.params).path_bindings))
    .map(([k, v]) => [k, typeof v === 'string' ? v : '']));
}

interface Source {
  name: string;
  id?: string;
  path: string;
  state: 'missing' | 'pending' | 'ready';
}
export interface Preview {
  text: string;
  issue: string;
  sources: Source[];
}

function read(root: unknown, parts: string[]): unknown {
  let value = root;
  for (const key of parts) {
    if (value == null || typeof value !== 'object' || !Object.hasOwn(value, key)) return;
    if (Array.isArray(value) && !/^\d+$/.test(key)) return;
    value = (value as Fields)[key];
  }
  return value;
}

export function preview(graph: WorkflowGraph, node: WorkflowNode, input: Fields, outputs: Fields = {}, saved?: RequestMeta, samples: Fields = {}): Preview {
  const p = fieldsOf(node.params);
  const api = node.kind === 'api_run';
  const trigger = graph.nodes.find(n => n.kind === 'manual_trigger');
  const seed: Fields = { ...fieldsOf(trigger?.params), ...input };
  for (const k of Object.keys(seed)) {
    if (k.startsWith('origin_') || ['review_previous_run_id', 'attachments', 'event', 'trigger_deadline', 'channel', 'chat', 'thread'].includes(k) ||
      (k === 'research_dir' && typeof seed[k] !== 'boolean')) delete seed[k];
  }
  const sources = new Map<string, Source>();
  const before = ancestors(graph, node.id);
  let issue = '';
  let expanded = 0;
  let bytes = 0;
  function replace(path: string) {
    if (!api && (++expanded > 512 || bytes > 1024 * 1024)) {
      issue ||= 'Reduce this prompt to 512 references and 1 MiB.';
      return '';
    }
    const parts = path.split('.');
    const isInput = parts[0] === 'input' && parts.length > 1;
    const step = isInput ? trigger : graph.nodes.find(n => n.id === parts[1] && before.has(n.id) && parts[0] === 'steps' && parts[2] === 'output');
    const sample = Object.hasOwn(samples, path) && (isInput || !!step);
    const pending = !sample && !isInput && !!step && !Object.hasOwn(outputs, step.id);
    const value = sample ? samples[path] : isInput ? read(seed, parts.slice(1)) : step ? read(outputs, [step.id, ...parts.slice(3)]) : undefined;
    const missing = value == null || (typeof value === 'string' && !value.trim());
    const name = step?.name || step?.id || (isInput ? 'Start' : 'Unknown source');
    const source: Source = { name, id: step?.id, path, state: pending ? 'pending' : missing ? 'missing' : 'ready' };
    sources.set(path, source);
    if (pending) return '‹' + name + ' · at run time›';
    if (missing) {
      issue ||= 'Missing {' + path + '} from ' + name + '.';
      return '‹missing›';
    }
    const text = typeof value === 'string' ? value : JSON.stringify(value);
    if (!api) {
      bytes += new TextEncoder().encode(text).length;
      return text;
    }
    if (!['string', 'number'].includes(typeof value) || ['.', '..'].includes(text) ||
        new TextEncoder().encode(text).length > 2048 || /\p{Cc}/u.test(text)) {
      issue ||= 'Invalid path segment from {' + path + '}.';
      return '‹invalid›';
    }
    return encodeURIComponent(text.replace(/[\uD800-\uDFFF]/gu, '�')).replace(/[!'()*]/g, c => '%' + c.charCodeAt(0).toString(16).toUpperCase());
  }
  let text = '';
  if (api) {
    if (p.request_id) {
      if (!saved || saved.id !== p.request_id) issue = 'Checking the saved request…';
      else if (saved.issue) issue = saved.issue;
      else if (saved.method.toUpperCase() !== String(p.method ?? 'GET').toUpperCase() ||
        (p.request_updated_at && p.request_updated_at !== saved.updated)) issue = 'The saved request changed. Review and select it again.';
    }
    const bindings = pathBindings(node);
    const url = saved?.target ?? String(p.url ?? '');
    const available = slots(url);
    if (Object.keys(bindings).some(k => !available.includes(k))) issue ||= 'A mapped parameter is no longer in the request path.';
    const target = splitTarget(url).map((segment, i) => {
      const key = i ? slot(segment) : undefined;
      return key && Object.hasOwn(bindings, key) ? replace(bindings[key]) : segment;
    }).join('/');
    text = String(saved?.method ?? p.method ?? 'GET') + ' ' + target;
  } else {
    const pattern = /(?<!\{)(\\?)\{(input\.[\w-]+(?:\.[\w-]+)*|steps\.[\w:-]+\.output(?:\.[\w-]+)*)\}(?!\})/g;
    text = String(p.prompt ?? '').replace(pattern, (token: string, escaped: string, path: string) =>
      escaped ? token.slice(1) : replace(path));
    if (expanded && new TextEncoder().encode(text).length > 1024 * 1024) issue ||= 'Resolved prompt exceeds 1 MiB. Select a smaller field.';
  }
  return { text, issue, sources: [...sources.values()] };
}

/** A required value failed at dispatch (for example, its source was skipped).
 * Link only to a step that belongs to this run. Null selects the run input. */
export function missingOrigin(error: string | null | undefined, nodes: readonly { node_id: string }[]) {
  const path = /Missing required value \{([^{}]+)\}/.exec(error ?? '')?.[1];
  if (path?.startsWith('input.')) return { id: null };
  const id = path?.match(/^steps\.([\w:-]+)\.output(?:\.|$)/)?.[1];
  return id && nodes.some(n => n.node_id === id) ? { id } : undefined;
}
