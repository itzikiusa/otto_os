// A polling loop (poll + sleep repeated, "Retrying in N"): the block header
// already says what was waited for, how many checks and the final state; the
// body is one row per check — its summary, its key=value fields with the
// values that changed marked, and its lines on demand.
import type { JenkinsLogBlockBody } from '../../../../../lib/api/types';
import type { BodyRow } from '../logRows';
import { arr, lineRows } from './common.ts';
import { fieldRows } from './fields.ts';

export function loopRows(body: JenkinsLogBlockBody): BodyRow[] {
  const last = body.parts.length - 1;
  return body.parts.map((p, i): BodyRow => {
    const fields = p.kind === 'fields' ? arr<{ line: number; fields: [string, string][]; changed: string[] }>(p.data?.rows) : [];
    return {
      r: 'fold',
      line: p.lines[0],
      id: `c${i}`,
      label: `#${i + 1}  ${p.title ?? `${p.lines[1] - p.lines[0]} lines`}`,
      // The last check is the outcome: open.
      open: i === last,
      tone: i === last && body.block.status === 'failed' ? 'danger' : undefined,
      rows: fields.length ? fieldRows(fields, p.lines) : lineRows(p.lines),
    };
  });
}
