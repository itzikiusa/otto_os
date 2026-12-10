// Docker build (BuildKit or classic): one row per step — instruction,
// cached / done, time and a bar of where the time went — and each step's
// output on demand. Docker push: the summary, progress folded.
import type { BodyRow } from '../logRows';
import { arr, count, isRange, lineRows, num, outputFold, secs, str, type PartRenderer } from './common.ts';

interface Step {
  id: string;
  name: string;
  instruction: string;
  cached: boolean;
  done: boolean;
  error: boolean;
  seconds?: number;
  lines: [number, number];
}

export const dockerBuild: PartRenderer = (p, i) => {
  const steps = arr<Step>(p.data?.steps);
  if (!steps.length) return lineRows(p.lines);
  const max = Math.max(0.001, ...steps.map((s) => num(s.seconds) ?? 0));
  const cols = '4ch minmax(0, 1fr) 7ch 9ch 12ch';
  const out: BodyRow[] = [
    { r: 'cells', line: p.lines[0], cols, head: true, cells: [{ text: '#' }, { text: 'Step' }, { text: 'Result' }, { text: 'Time' }, { text: '' }] },
  ];
  for (const s of steps) {
    const sec = num(s.seconds);
    out.push({
      r: 'cells',
      line: isRange(s.lines) ? s.lines[0] : p.lines[0],
      cols,
      tone: s.error ? 'danger' : undefined,
      cells: [
        { text: str(s.id) ?? '', tone: 'dim', mono: true },
        { text: [str(s.name), str(s.instruction)].filter(Boolean).join(' '), mono: true },
        { text: s.error ? 'error' : s.cached ? 'cached' : s.done ? 'done' : 'running', tone: s.error ? 'danger' : s.cached ? 'dim' : s.done ? 'success' : 'info' },
        { text: secs(sec), mono: true },
        { text: '', bar: sec !== undefined ? sec / max : undefined },
      ],
    });
  }
  // A step's own output (more than its one header line) on demand, in step order.
  for (const s of steps) {
    if (!isRange(s.lines) || s.lines[1] - s.lines[0] < 2) continue;
    out.push({ r: 'fold', line: s.lines[0], id: `p${i}.s${s.id}`, label: `Step ${s.id} output · ${count(s.lines[1] - s.lines[0], 'line')}`, open: s.error, rows: lineRows(s.lines) });
  }
  return out;
};

export const dockerPush: PartRenderer = (p, i) => {
  const d = p.data ?? {};
  const layers = num(d.layers);
  const out: BodyRow[] = [];
  if (str(d.tag)) out.push({ r: 'kv', line: p.lines[0], k: 'Image', v: str(d.tag)! });
  if (layers !== undefined) out.push({ r: 'kv', line: p.lines[0], k: 'Layers', v: `${count(layers, 'layer')} · ${p.title === 'docker pull' ? `${num(d.pulled) ?? 0} pulled` : `${num(d.pushed) ?? 0} pushed`} · ${num(d.existed) ?? 0} already existed` });
  if (str(d.digest)) out.push({ r: 'kv', line: p.lines[0], k: 'Digest', v: str(d.digest)! });
  return [...out, ...outputFold(p.lines, `p${i}.out`, 'Progress output')];
};
