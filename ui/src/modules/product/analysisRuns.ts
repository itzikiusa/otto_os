// A story's analysis runs as the Analysis tab lists them.
import { runStatus, type StatusInfo } from '../../lib/status';
import { rel } from '../../lib/stores/now.svelte';
import type { ProductAnalysis } from './types';

/** Shared run vocabulary (lib/status.ts); `partial` (some agents failed)
 *  is analysis-specific and reads as a warning. */
export function anStatus(s: string): StatusInfo {
  return s === 'partial' ? { key: 'partial', label: 'Partial', tone: 'warning' } : runStatus(s);
}

/** The run started last (ISO times, so they compare as text). */
export function newestRun(runs: readonly ProductAnalysis[]): ProductAnalysis | undefined {
  return runs.length ? runs.reduce((best, cur) => ((cur.created_at ?? '') > (best.created_at ?? '') ? cur : best)) : undefined;
}

export function runWhen(at: string | null): string {
  if (!at) return '';
  try { return rel(at); } catch { return at; }
}
