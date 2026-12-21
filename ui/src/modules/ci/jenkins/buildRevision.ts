import type { JenkinsBuildDetail, PrSummary } from '../../../lib/api/types';

export interface BuildReference {
  controller: string;
  controllerName: string;
  workspace?: string;
  job: string;
  number: number;
  revision: string;
  branch?: string;
  failed: string[];
  stage: string;
  anchor?: { line: number; offset: number };
  origin?: string;
  /** Optional failed assertion location to open directly in a revision-pinned source viewer (OT-25.07). */
  assertion?: {
    path: string;
    line: number;
    column?: number;
    message?: string;
  };
}

export function fullRevision(raw?: string): string | null {
  return raw && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(raw) ? raw.toLowerCase() : null;
}

export function sameBuild(ref: BuildReference, detail: JenkinsBuildDetail): boolean {
  return detail.number === ref.number && !!fullRevision(ref.revision) &&
    fullRevision(detail.revision) === fullRevision(ref.revision);
}

// A branch can move after a build. An abbreviated PR head or branch name
// alone is a lead only. Never substitute either for the revision Jenkins ran.
export function relatedChanges(ref: BuildReference, rows: readonly PrSummary[]) {
  const sha = fullRevision(ref.revision);
  if (!sha) return [];
  const branch = ref.branch?.replace(/^refs\/(?:remotes\/origin|heads)\//, '');
  return rows.flatMap(pr => {
    const head = pr.head_sha?.toLowerCase();
    const exact = head === sha;
    const short = head && /^[a-f0-9]{7,63}$/.test(head) && sha.startsWith(head);
    const named = branch && pr.source_branch === branch;
    if (!exact && !short && !named) return [];
    const basis = exact ? 'Same revision' : short ? 'Possible · abbreviated revision' :
      head ? 'Possible · same branch, different revision' : 'Possible · same branch';
    return [{ pr, exact, basis }];
  }).sort((a, b) => Number(b.exact) - Number(a.exact));
}
