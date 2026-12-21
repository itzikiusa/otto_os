import { safeJsonParseResult } from '../../lib/safeJson';
import type { ApiDraft } from '../../lib/stores/apiClient/model';

function shape(value: unknown, depth = 0): unknown {
  if (depth > 64) return 'deep';
  if (value == null) return 'null';
  if (Array.isArray(value)) {
    const distinct = new Map<string, unknown>();
    for (const item of value) {
      const nested = shape(item, depth + 1);
      distinct.set(JSON.stringify(nested), nested);
    }
    return [...distinct.keys()].sort().map(k => distinct.get(k));
  }
  if (typeof value !== 'object') return typeof value;
  return Object.fromEntries(Object.entries(value).sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0)
    .map(([key, v]) => [key, shape(v, depth + 1)]));
}

function bodyShape(draft: ApiDraft): unknown {
  const body = draft.body;
  switch (draft.body_mode) {
    case 'json': {
      const parsed = safeJsonParseResult(body);
      return parsed.ok ? shape(parsed.value) : 'invalid';
    }
    case 'form': return [...new URLSearchParams(body).keys()].sort();
    case 'multipart': {
      const parsed = safeJsonParseResult(body);
      return parsed.ok && Array.isArray(parsed.value) ? parsed.value.map(r => [r?.key, r?.type]) : 'invalid';
    }
    case 'graphql': {
      const vars = safeJsonParseResult(draft.graphql_variables);
      return [body.replace(/"([^"\\]|\\.)*"/g, '""').replace(/\s+/g, ' '), vars.ok ? shape(vars.value) : null];
    }
    default: return null;
  }
}

/** Compact change detector for an example embedded in editable Markdown.
 * Never persist another copy of the request, headers, or sample values. */
export function exampleMarker(draft: ApiDraft): string {
  const keys = (rows: ApiDraft['headers']) => rows.filter(r => r.enabled !== false).map(r => r.key).sort();
  const [route, query] = draft.url.split(/[?#]/);
  const structure = JSON.stringify([
    draft.kind, draft.method, route, [...new URLSearchParams(query).keys()].sort(),
    keys(draft.query), keys(draft.headers), draft.body_mode, bodyShape(draft),
    draft.grpc_method, draft.proto,
  ]);
  let hash = 2166136261;
  for (let i = 0; i < structure.length; i++) hash = Math.imul(hash ^ structure.charCodeAt(i), 16777619);
  return `<!-- otto-example-v1 ${(hash >>> 0).toString(16)} -->`;
}

export function staleExamples(docs: string, draft: ApiDraft): number[] {
  const markers = docs.match(/^<!-- otto-example-v1 [a-f0-9]+ -->$/gm);
  if (!markers) return [];
  const expected = exampleMarker(draft);
  return markers.flatMap((m, i) => m === expected ? [] : [i + 1]);
}
