// YAML and files (Dockerfile, .properties, .env, XML, SQL, Groovy, shell):
// titled with the file name, highlighted with Otto's highlighter, numbered,
// folded past 12 lines.
import type { BodyRow } from '../logRows';
import { count, foldTail, langFor, lineRows, str, type PartRenderer } from './common.ts';

export const FOLD_AFTER = 12;

export const code: PartRenderer = (p, i) => {
  const language = str(p.data?.language) ?? (p.kind === 'yaml' ? 'yaml' : undefined);
  const name = str(p.data?.name) ?? p.title;
  const n = p.lines[1] - p.lines[0];
  const head: BodyRow[] = name ? [{ r: 'title', line: p.lines[0], tag: p.kind === 'yaml' ? 'YAML' : 'FILE', text: name, right: `${language ?? 'text'} · ${count(n, 'line')}` }] : [];
  return [...head, ...foldTail(lineRows(p.lines, langFor(language), true), FOLD_AFTER, `p${i}.more`, (k) => count(k, 'more line'))];
};
