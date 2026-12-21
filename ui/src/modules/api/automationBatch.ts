import type { ApiAutomationRun, ApiAutomationStep, ApiEnvironment, ApiRequest } from '../../lib/api/types';
import {safeJsonParseResult} from '../../lib/safeJson.ts';

type Row = Record<string, unknown>;
export type DatasetFormat = 'json' | 'csv';
export type Batch = { dataset?: Row[]; count: number; error: string };
export const maxDataset = 1024 * 1024;

// Keep identifiers and quoted cells as text. Only infer unambiguous safe
// decimals and booleans. In particular, a bare 007 is never a number.
function cell(value: string, quoted: boolean): string | number | boolean {
  if (quoted) return value;
  if (value === 'true' || value === 'false') return value === 'true';
  if (/^-?(0|[1-9]\d*)(\.\d+)?$/.test(value) && value.length <= 15) return Number(value);
  return value;
}

function csvRows(text: string): Row[] {
  const rows: Row[] = [];
  let headers: string[] = [];
  let fields: unknown[] = [];
  let value = '', quoted = false, open = false;
  const source = text.replace(/^\uFEFF/, '');
  for (let i = 0; i <= source.length; i++) {
    const c = source[i];
    if (open) {
      if (c === undefined) throw Error(`Unclosed quote in row ${rows.length + 2}.`);
      if (c !== '"') value += c;
      else if (source[i+1] === '"') { value += '"'; i++; }
      else open = false;
    } else if (c === ',' || c === '\n' || c === '\r' || c === undefined) {
      if (c === '\r' && source[i+1] === '\n') i++;
      if (c !== ',' && !quoted && !value && fields.length === 0) continue;
      fields.push(headers.length ? cell(value, quoted) : value.trim());
      quoted = false;
      value = '';
      if (c === ',') continue;
      if (!headers.length) {
        headers = fields.map(String);
        if (headers.includes('')) throw Error('Every CSV column needs a header.');
        if (new Set(headers).size !== headers.length) throw Error('Duplicate CSV headers. Give each column a unique name.');
      } else {
        if (headers.length !== fields.length) throw Error(`Row ${rows.length + 2} needs ${headers.length} columns. Found ${fields.length}.`);
        rows.push(Object.fromEntries(headers.map((key, j) => [key, fields[j]])));
      }
      fields = [];
    } else if (!quoted && !value && c === '"') {
      open = quoted = true;
    } else {
      if (quoted || c === '"') throw Error(`Unexpected character in CSV column ${fields.length + 1}. Check the quotes.`);
      value += c;
    }
  }
  return rows;
}

export function parseBatch(text: string, format: DatasetFormat, steps: number): Batch {
  const fail = (error: string): Batch => ({count: 0, error});
  if (!text.trim()) return {count: steps, error: steps > 1000 ? 'Limit the automation to 1,000 requests.' : ''};
  if (text.length > 2 * maxDataset) return fail('Dataset input is too large. Use up to 1 MiB of rows.');
  try {
    let dataset: Row[];
    if (format === 'csv') dataset = csvRows(text);
    else {
      const result = safeJsonParseResult<Row[]>(text);
      if (!result.ok || !Array.isArray(result.value) ||
          result.value.some(r => !r || typeof r !== 'object' || Array.isArray(r))) {
        return fail('Use a JSON array of objects, one per row.');
      }
      dataset = result.value;
    }
    const count = dataset.length * steps;
    // Validate the preview even when a row-count error takes precedence.
    const encoded = JSON.stringify(dataset);
    const error = !dataset.length ? 'Empty batch. No requests will be sent.'
      : count > 1000 ? 'Reduce the number of rows or steps to stay within 1,000 requests.'
      : new TextEncoder().encode(encoded).length > maxDataset ? 'Dataset exceeds 1 MiB. Use fewer rows.' : '';
    return {dataset, count, error};
  } catch (e) {
    return fail(e instanceof Error ? e.message : 'Check the dataset format.');
  }
}

// Only report an order conflict when an extraction exists. Standalone
// placeholders can also be supplied dynamically by a pre-request script.
export function requestVariables(request: Partial<ApiRequest>): string[] {
  const texts = [request.url ?? '', JSON.stringify(request.auth ?? {})];
  for (const pair of [...(request.headers ?? []), ...(request.query ?? [])]) {
    if (pair.enabled !== false && pair.key) texts.push(pair.key, pair.value);
  }
  if (request.body_mode && request.body_mode !== 'none') {
    let body = request.body ?? '';
    if (request.body_mode === 'form') body = body.replace(/%7B/gi, '{').replace(/%7D/gi, '}');
    texts.push(body);
    if (request.body_mode === 'graphql') texts.push(request.extras?.graphql_variables ?? '');
  }
  const variables = new Set<string>();
  for (const text of texts) {
    for (const match of text.matchAll(/\{\{\s*([^{}]+?)\s*\}\}/g)) variables.add(match[1]);
  }
  return [...variables];
}

export function orderConflicts(
  steps: ApiAutomationStep[], inputs: Map<string,string[]>, environment: ApiEnvironment | null,
  dataset?: Row[],
): Map<number, string[]> {
  const conflicts = new Map<number, string[]>();
  const available = new Set([...Object.keys(environment?.variables ?? {}), ...(environment?.secret_keys ?? [])]);
  const produced = new Set(steps.flatMap(step => step.extract.filter(e => e.path.trim()).map(e => e.var)));
  steps.forEach((step, i) => {
    const missing = (inputs.get(step.request_id) ?? []).filter(key => produced.has(key) && !available.has(key)
      && !(dataset?.length && dataset.every(row => Object.hasOwn(row, key) && row[key] != null)));
    if (missing.length) conflicts.set(i, missing);
    for (const ex of step.extract) if (ex.path.trim()) available.add(ex.var);
  });
  return conflicts;
}

export interface RetryRow {
  id: string;
  row: number;
  step: number;
  names: string[];
  count: number;
  environment: string | null;
}

export function retryRows(run: ApiAutomationRun | null, now = Date.now()): RetryRow[] {
  if (!run || run.status !== 'failed' || !Array.isArray(run.snapshot)) return [];
  if (run.finished_at && now - Date.parse(run.finished_at) >= 15 * 60_000) return [];
  const rows: RetryRow[] = [];
  const snapshot = run.snapshot;
  let verified = true;
  let index = 0;
  run.report.steps.forEach((step, i) => {
    const row = run.result_rows[i];
    if (i === 0 || row !== run.result_rows[i - 1]) { index = 0; verified = true; }
    const names = snapshot[index]?.recover_ids;
    if (!step.ok && verified && run.result_rows[i+1] !== row && run.result_ids[i] && Array.isArray(names) && names.length) {
      rows.push({id: run.result_ids[i], row, step: index, names, count: snapshot.length - index, environment: run.environment_id});
    }
    verified = verified && step.ok && step.status != null && step.status >= 200 && step.status < 300;
    index++;
  });
  return rows;
}

export function timeoutHints(run: ApiAutomationRun | null, environment: string | null): Map<string, number> {
  const observed = new Map<string, number>();
  if (!run || run.environment_id !== environment || !Array.isArray(run.snapshot)) return observed;
  const configured = new Set(run.snapshot.filter(s => s?.timeout_ms > 0).map(s => s.request_id));
  for (const result of run.report.steps) {
    if (configured.has(result.request_id)) continue;
    const ms = result.duration_ms || (/timed? ?out|timeout/i.test(result.error ?? '') ? 60_000 : 0);
    if (ms >= 5000) observed.set(result.request_id, Math.max(observed.get(result.request_id) ?? 0, ms));
  }
  return observed;
}

export function suggestedTimeout(observedMs: number): number {
  return Math.min(3_600_000, Math.ceil(1.5 * observedMs / 1000) * 1000);
}
