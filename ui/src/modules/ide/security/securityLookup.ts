import type { ReachFilter } from './securityViewModel';
import type { SecurityFinding, SecurityReachState } from '../../../lib/api/types';

type Row = Pick<SecurityFinding, 'rule' | 'cve_ids' | 'cwe_ids' | 'reachability'>;
type Evidence = SecurityReachState | 'unknown';

const identifier = /^(?:CVE-\d{4}-\d{4,}|CWE-\d+)$/i;
const states: Evidence[] = ['unknown', 'called', 'flow_reported', 'no_call_found', 'dependency_only'];

/** Compact inverted index of identifiers supplied in a report. Offsets map
 * back to the caller's immutable rows. No messages, source or URLs are indexed. */
export class ReportLookup {
  private readonly offsets = new Map<string, number[]>();
  private readonly evidence: Uint8Array;
  readonly size: number;

  constructor(rows: readonly Row[]) {
    this.size = rows.length;
    this.evidence = new Uint8Array(rows.length);
    const add = (name: string, offset: number) => {
      if (typeof name !== 'string' || !identifier.test(name)) return;
      const key = name.toUpperCase();
      const hits = this.offsets.get(key);
      if (!hits) this.offsets.set(key, [offset]);
      else if (hits[hits.length - 1] !== offset) hits.push(offset);
    };
    for (let i = 0; i < rows.length; i++) {
      const row = rows[i];
      this.evidence[i] = Math.max(0, states.indexOf(row.reachability?.state ?? 'unknown'));
      add(row.rule, i);
      if (Array.isArray(row.cve_ids)) for (const id of row.cve_ids) add(id, i);
      if (Array.isArray(row.cwe_ids)) for (const id of row.cwe_ids) add(id, i);
    }
  }

  find(id: string, evidence?: Evidence): readonly number[] {
    const hits = this.offsets.get(id.toUpperCase()) ?? [];
    if (!evidence) return hits;
    const state = states.indexOf(evidence);
    return hits.filter(i => this.evidence[i] === state);
  }
}

// Keep ordinary free text search unchanged. Build on the first exact lookup,
// then reuse the index until the daemon replaces this report's raw array.
const indexes = new WeakMap<readonly SecurityFinding[], ReportLookup>();
export function lookupCandidates(rows: readonly SecurityFinding[], query: string, reach?: ReachFilter) {
  const match = /^id:(\S+)$/i.exec(query.trim());
  if (!match || !identifier.test(match[1])) return { rows, search: query };
  let index = indexes.get(rows);
  if (!index) {
    index = new ReportLookup(rows);
    indexes.set(rows, index);
  }
  // Compound filters (partial traces, cross-repo, etc.) still run in the view model.
  const evidence = reach === 'unassessed' ? 'unknown' : states.find(s => s === reach);
  return { rows: index.find(match[1], evidence).map(i => rows[i]), search: '' };
}
