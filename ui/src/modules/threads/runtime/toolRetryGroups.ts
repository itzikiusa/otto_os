// OT-03.21: Group repeated tool retries beneath their first failure in the
// runtime work log, preserving exact per-attempt errors and final status
// without collapsing unrelated tool calls or crossing thread boundaries.
import type { TurnItem } from '../../../lib/api/types';
import { workLabel, type WorkEntry } from './timeline.ts';

function stripCdPrefix(cmd: string): string {
  const out = cmd.replace(/^\s*(?:cd|pushd)\s+(?:"[^"]*"|'[^']*'|[^\s;&|]+)\s*(?:&&|;)\s*/, '');
  return out.trim() ? out : cmd;
}

function relativeToCwd(text: string, cwd: string | null | undefined): string {
  const root = cwd?.replace(/\/+$/, '');
  if (!root || root === '' || root === '/') return text;
  return text.split(`${root}/`).join('');
}

function cleanRowLabel(item: TurnItem, cwd: string | null | undefined): string {
  const raw = workLabel(item);
  return relativeToCwd(item.type === 'command_execution' ? stripCdPrefix(raw) : raw, cwd);
}

export interface ToolRetryGroup {
  kind: 'retry-group';
  id: string;
  signature: string;
  label: string;
  firstFailure: WorkEntry;
  retries: WorkEntry[];
  retryCount: number;
  finalStatus: 'failed' | 'completed' | 'running';
  summaryLabel: string;
}

export type GroupedWorkItem =
  | { kind: 'single'; entry: WorkEntry }
  | ToolRetryGroup;

const RETRYABLE_TYPES: ReadonlySet<TurnItem['type']> = new Set([
  'command_execution',
  'file_change',
  'web_search',
  'dynamic_tool',
]);

function isFailedEntry(entry: WorkEntry): boolean {
  const { item } = entry;
  if (item.status === 'failed') return true;
  if ('error' in item && typeof item.error === 'string' && item.error.trim().length > 0) return true;
  if (item.type === 'command_execution' && typeof item.exit_code === 'number' && item.exit_code !== 0) return true;
  return false;
}

function canonicalValue(value: unknown, cwd: string | null | undefined): string {
  if (value === null || value === undefined) return '';
  if (typeof value === 'string') return relativeToCwd(value, cwd).replace(/\s+/g, ' ').trim().toLowerCase();
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  if (Array.isArray(value)) return `[${value.map((v) => canonicalValue(v, cwd)).join(',')}]`;
  if (typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([k, v]) => `${k.toLowerCase()}=${canonicalValue(v, cwd)}`);
    return `{${entries.join(',')}}`;
  }
  return String(value);
}

/** Canonical signature for matching retries of the same tool invocation.
 *  Includes the concrete invocation target & arguments (not just a generic
 *  display title) so distinct targets stay separate while identical retries
 *  group cleanly (OT-03.21). */
export function toolRetrySignature(item: TurnItem, cwd?: string | null): string | null {
  if (!RETRYABLE_TYPES.has(item.type)) return null;
  if (item.type === 'command_execution') {
    const cmd = relativeToCwd(stripCdPrefix(item.input || item.title || ''), cwd)
      .replace(/\s+/g, ' ')
      .trim()
      .toLowerCase();
    return cmd ? `command_execution::${cmd}` : null;
  }
  if (item.type === 'file_change') {
    const path = relativeToCwd(item.file_name || item.title || '', cwd)
      .replace(/\\/g, '/')
      .replace(/^\.\//, '')
      .trim()
      .toLowerCase();
    return path ? `file_change::${path}` : null;
  }
  if (item.type === 'web_search') {
    const terms = (item.patterns?.length ? item.patterns : [item.title ?? ''])
      .map((p) => p.replace(/\s+/g, ' ').trim().toLowerCase())
      .filter(Boolean)
      .join('|');
    return terms ? `web_search::${terms}` : null;
  }
  if (item.type === 'dynamic_tool') {
    const tool = item.tool_name.trim().toLowerCase();
    const argsSig = canonicalValue(item.input, cwd);
    const labelSig = cleanRowLabel(item, cwd).replace(/\s+/g, ' ').trim().toLowerCase();
    if (!tool && !labelSig) return null;
    return `dynamic:${tool}::${argsSig || labelSig}`;
  }
  return null;
}

/** Fold consecutive retries of the same tool call directly beneath its first
 *  failure. Non-failing calls and distinct tools stay standalone rows. */
export function groupRepeatedToolRetries(
  entries: readonly WorkEntry[],
  cwd?: string | null,
): GroupedWorkItem[] {
  const out: GroupedWorkItem[] = [];
  let i = 0;

  while (i < entries.length) {
    const first = entries[i];
    const sig = toolRetrySignature(first.item, cwd);
    if (!sig || !isFailedEntry(first)) {
      out.push({ kind: 'single', entry: first });
      i++;
      continue;
    }

    const retries: WorkEntry[] = [];
    let j = i + 1;
    while (j < entries.length) {
      const next = entries[j];
      const nextSig = toolRetrySignature(next.item, cwd);
      if (nextSig !== sig) break;
      retries.push(next);
      j++;
      // Once a retry succeeds, stop grouping further independent runs.
      if (!isFailedEntry(next) && next.item.status === 'completed') break;
    }

    if (retries.length === 0) {
      out.push({ kind: 'single', entry: first });
      i++;
      continue;
    }

    const last = retries[retries.length - 1];
    const finalStatus: ToolRetryGroup['finalStatus'] =
      last.item.status === 'running' || last.item.status === 'pending'
        ? 'running'
        : isFailedEntry(last)
          ? 'failed'
          : 'completed';

    const label = cleanRowLabel(first.item, cwd);
    const retryWord = retries.length === 1 ? '1 retry' : `${retries.length} retries`;
    const outcomeWord =
      finalStatus === 'completed'
        ? 'succeeded on retry'
        : finalStatus === 'running'
          ? 'retrying'
          : 'still failing';

    out.push({
      kind: 'retry-group',
      id: `retry:${first.item.id}`,
      signature: sig,
      label,
      firstFailure: first,
      retries,
      retryCount: retries.length,
      finalStatus,
      summaryLabel: `${label} · 1st failure + ${retryWord} (${outcomeWord})`,
    });
    i = j;
  }

  return out;
}
