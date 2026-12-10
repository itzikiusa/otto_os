// An HTTP call (httpRequest step or curl -v): method, URL, status on one row;
// headers and the body on demand, the body formatted by its content.
import type { BodyRow } from '../logRows';
import { arr, count, httpTone, isRange, lineRows, num, str, type PartRenderer } from './common.ts';

export const http: PartRenderer = (p, i) => {
  const d = p.data ?? {};
  const status = num(d.status);
  const url = str(d.url) ?? '';
  const out: BodyRow[] = [
    {
      r: 'title',
      line: p.lines[0],
      tag: (str(d.method) ?? 'HTTP').toUpperCase(),
      text: url,
      href: /^https?:\/\//.test(url) ? url : undefined,
      right: status !== undefined ? `${status}${str(d.reason) ? ` ${str(d.reason)}` : ''}` : undefined,
      tone: httpTone(status),
    },
  ];
  const kv = (list: unknown): BodyRow[] => arr<unknown[]>(list).map((h) => ({ r: 'kv', line: p.lines[0], k: String(h[0] ?? ''), v: String(h[1] ?? '') }));
  const req = kv(d.request_headers);
  const res = kv(d.response_headers);
  if (req.length) out.push({ r: 'fold', line: p.lines[0], id: `p${i}.req`, label: `Request headers · ${req.length}`, rows: req });
  if (res.length) out.push({ r: 'fold', line: p.lines[0], id: `p${i}.res`, label: `Response headers · ${res.length}`, rows: res });
  if (isRange(d.body_lines) && d.body_lines[1] > d.body_lines[0]) {
    const n = d.body_lines[1] - d.body_lines[0];
    out.push({ r: 'fold', line: d.body_lines[0], id: `p${i}.body`, label: `Body · ${count(n, 'line')}`, open: n <= 20, rows: lineRows(d.body_lines, 'json', true) });
  }
  out.push({ r: 'fold', line: p.lines[0], id: `p${i}.raw`, label: `Output · ${count(p.lines[1] - p.lines[0], 'line')}`, rows: lineRows(p.lines) });
  return out;
};
