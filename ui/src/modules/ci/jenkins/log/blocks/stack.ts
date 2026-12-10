// A stack trace (Java, Go panic, Python, Node): the message first, the
// application's frames shown, library frames folded.
import type { BodyRow } from '../logRows';
import { arr, count, str, type PartRenderer } from './common.ts';

export const stack: PartRenderer = (p, i) => {
  const app = new Set(arr<number>(p.data?.app_frames));
  const [from, end] = p.lines;
  const out: BodyRow[] = [{ r: 'title', line: from, tag: 'TRACE', tone: 'danger', text: str(p.data?.message) ?? '' }];
  // The message's own line(s) are the title; frames in order, runs of library frames folded.
  let lib: BodyRow[] = [];
  const flush = () => {
    if (lib.length === 1) out.push(lib[0]);
    else if (lib.length > 1) out.push({ r: 'fold', line: lib[0].line, id: `p${i}.f${lib[0].line}`, label: count(lib.length, 'library frame'), rows: lib });
    lib = [];
  };
  for (let l = from + 1; l < end; l++) {
    if (app.has(l) || app.size === 0) {
      flush();
      out.push({ r: 'line', line: l });
    } else lib.push({ r: 'line', line: l });
  }
  flush();
  return out;
};
