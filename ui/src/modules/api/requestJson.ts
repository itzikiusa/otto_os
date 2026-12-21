import { parser } from '@lezer/json';
import { safeJsonParseResult } from '../../lib/safeJson.ts';

// Preserve UTF-16 offsets so CodeMirror and the compact textarea can jump to
// the same character. Never resolve variables or print parser excerpts.
export function maskJsonVariables(text: string): string {
  let quoted = false, escaped = false, start = 0;
  const parts: string[] = [];
  for (const match of text.matchAll(/\{\{[^{}\r\n]+\}\}/g)) {
    const at = match.index;
    for (let i = start; i < at; i++) {
      if (escaped) escaped = false;
      else if (quoted && text[i] === '\\') escaped = true;
      else if (text[i] === '"') quoted = !quoted;
    }
    const width = match[0].length;
    parts.push(text.slice(start, at), quoted ? ' '.repeat(width) : 'null'.padEnd(width));
    start = at + width;
    escaped = false;
  }
  if (!parts.length) return text;
  return parts.join('') + text.slice(start);
}

export function requestJsonError(text: string) {
  if (!text.trim() || text.length > 256 * 1024) return null;
  const masked = maskJsonVariables(text);
  if (safeJsonParseResult(masked).ok) return null;
  // WebKit JSON errors often lack a position. Lezer exposes error spans
  // independently of the browser and without loading the editor.
  const cursor = parser.parse(masked).cursor();
  let offset = text.length;
  do {
    if (cursor.type.isError) { offset = cursor.from; break; }
  } while (cursor.next());
  const before = text.slice(0, offset).split(/\r\n?|\n/);
  return { offset, line: before.length, column: before[before.length - 1].length + 1 };
}
