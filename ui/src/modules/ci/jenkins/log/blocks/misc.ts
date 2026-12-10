// The rarer blocks: git checkout summary, the input step (a slot for the
// approval card), Kubernetes / Helm / Argo rows, other tools' fold groups.
import type { BodyRow } from '../logRows';
import { arr, count, lineRows, num, outputFold, str, type PartRenderer } from './common.ts';

export const git: PartRenderer = (p, i) => {
  const d = p.data ?? {};
  const head = [str(d.branch), str(d.commit)?.slice(0, 8)].filter(Boolean).join(' @ ');
  return [
    ...(head || str(d.subject) ? [{ r: 'title', line: p.lines[0], tag: 'GIT', text: [head, str(d.subject)].filter(Boolean).join('  '), right: str(d.remote) } as BodyRow] : []),
    ...outputFold(p.lines, `p${i}.cmds`, 'Git commands'),
  ];
};

export const input: PartRenderer = (p, i) => [
  { r: 'slot', line: p.lines[0], slot: 'input', data: { ...(p.data ?? {}) } },
  ...outputFold(p.lines, `p${i}.out`),
];

function outcomeTone(o: string) {
  const s = o.toLowerCase();
  if (/(fail|error|degraded|missing|crash|backoff)/.test(s)) return 'danger' as const;
  if (/(progress|pending|waiting|outofsync|out of sync)/.test(s)) return 'warning' as const;
  if (/(created|configured|unchanged|deployed|synced|healthy|success|rolled out|successfully)/.test(s)) return 'success' as const;
  return undefined;
}

export const k8s: PartRenderer = (p, i) => {
  const rows = arr<{ line: number; resource: string; outcome: string }>(p.data?.rows);
  if (!rows.length) return lineRows(p.lines);
  const cols = 'minmax(0, 1fr) minmax(0, 24ch)';
  return [
    ...rows.map((r): BodyRow => {
      const outcome = str(r.outcome) ?? '';
      const res = str(r.resource) ?? '';
      return { r: 'cells', line: num(r.line) ?? p.lines[0], cols, cells: [{ text: res, mono: true, href: /^https?:\/\//.test(res) ? res : undefined }, { text: outcome, tone: outcomeTone(outcome) }] };
    }),
    ...outputFold(p.lines, `p${i}.out`),
  ];
};

/** A group that is the whole block (a GitHub `##[group]`) shows its lines: the block row is already its fold. */
export const group: PartRenderer = (p, i, b) =>
  p.lines[0] === b.lines[0] && p.lines[1] === b.lines[1]
    ? lineRows(p.lines)
    : [{ r: 'fold', line: p.lines[0], id: `p${i}.g`, label: `${str(p.data?.title) ?? p.title ?? 'Group'} · ${count(p.lines[1] - p.lines[0], 'line')}`, rows: lineRows(p.lines) }];
