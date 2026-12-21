import { childPath } from '../../lib/api/jsonTree.ts';
import { safeJsonParseResult } from '../../lib/safeJson.ts';
import { parseResponsePath, responseValue } from './responseSearch.ts';

export function requestDefinitionHref(requestId: string): string {
  return `#/api/${encodeURIComponent(requestId)}`;
}

type Check = { passed: boolean; skipped?: boolean };
export function assertionCounts(steps: readonly { assertions: readonly Check[] }[]) {
  const counts = { passed: 0, failed: 0, skipped: 0 };
  for (const step of steps) {
    for (const line of step.assertions) {
      counts[line.skipped ? 'skipped' : line.passed ? 'passed' : 'failed']++;
    }
  }
  return counts;
}

export type ResponseRule = { path: string; mode: 'required' | 'optional' | 'ignore' };
type Body = { body: string; truncated?: boolean; too_large?: boolean };
export const incompleteBody = (r: Body): boolean => !!(r.too_large || r.truncated);
export function valueKind(value: unknown): string {
  if (value === undefined) return 'missing';
  if (value === null) return 'null';
  return Array.isArray(value) ? 'array' : typeof value;
}

export function evaluateContract(baseline: Body, current: Body, rules: ResponseRule[]) {
  const unresolved = (reason: string) => ({ result: 'Inconclusive', reason, lines: [] });
  if (incompleteBody(baseline) || incompleteBody(current)) return unresolved('A response is incomplete. Repeat with a smaller response.');
  if (!rules.some(rule => rule.mode !== 'ignore')) return unresolved('Select a required or optional field.');
  const before = safeJsonParseResult(baseline.body);
  if (!before.ok) return unresolved('The pinned response is not valid JSON.');
  const after = safeJsonParseResult(current.body);
  if (!after.ok) return { result: 'Failed', reason: 'The current response is not valid JSON.', lines: [] };
  const lines = rules.map(({ path, mode }) => {
    const parts = parseResponsePath(path);
    const expected = valueKind(responseValue(before.value, parts));
    const actual = valueKind(responseValue(after.value, parts));
    const outcome = mode === 'ignore' ? 'Ignored'
      : mode === 'optional' && actual === 'missing' ? 'Skipped'
      : expected === actual && expected !== 'missing' ? 'Passed' : 'Failed';
    return { path, outcome, actual, expected };
  });
  const result = lines.some(line => line.outcome === 'Failed') ? 'Failed'
    : lines.some(line => line.outcome === 'Passed') ? 'Passed' : 'Inconclusive';
  return { result, reason: result === 'Inconclusive' ? 'No selected fields could be checked.' : '', lines };
}

/** Emit only data paths and types as JSON literals. Never inline response
 *  values, or interpolate untrusted keys directly into script source. */
export function generateResponseTests(root: unknown, rules: ResponseRule[]): string {
  const specs = rules.filter(rule => rule.mode !== 'ignore').map(({ path, mode }) => {
    const keys = parseResponsePath(path);
    const kind = valueKind(responseValue(root, keys));
    if (kind === 'missing') throw new Error('Selected field is missing from the baseline.');
    return { path, keys, kind, optional: mode === 'optional' };
  });
  if (!specs.length) return '';
  const literal = JSON.stringify(specs).replace(/\u2028/g, '\\u2028').replace(/\u2029/g, '\\u2029');
  return `// Response field types
for (const field of ${literal}) {
  let value = pm.response.json();
  for (const key of field.keys) {
    if (value === null || typeof value !== 'object' ||
        Array.isArray(value) !== (typeof key === 'number') ||
        !Object.hasOwn(value, key)) {
      value = undefined;
      break;
    }
    value = value[key];
  }
  if (field.optional && value === undefined) {
    console.log('Skipped optional field ' + field.path);
    continue;
  }
  pm.test(field.path + ' · ' + field.kind, () => {
    if (value === undefined) throw new Error('Required field missing');
    const type = value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value;
    pm.expect(type).toBe(field.kind);
  });
}`;
}

export function graphErrors(value: unknown) {
  const out: { path: string; message: string }[] = [];
  if (!value || typeof value !== 'object' || !('errors' in value) || !Array.isArray(value.errors)) return out;
  for (const error of value.errors) {
    if (!error || typeof error.message !== 'string') continue;
    const parts: unknown[] = Array.isArray(error.path) ? error.path : [];
    let path = parts.length ? '$.data' : '';
    for (const part of parts) {
      if (typeof part !== 'string' && !(typeof part === 'number' && Number.isSafeInteger(part) && part >= 0)) {
        path = '';
        break;
      }
      path = childPath(path, part);
    }
    out.push({ message: error.message, path });
  }
  return out;
}
