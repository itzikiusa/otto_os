// A checkpoint represents one complete recorded hunk. Diff snippets, guesses
// about shifted line numbers and whole-file replacements are never applied.
export type Checkpoint = { line: number; before: string[]; after: string[] };
export const HISTORY_LIMIT = 2 * 1024 * 1024;

export function checkpoints(patch: string | undefined, path: string): Checkpoint[] {
  if (!patch || patch.length > HISTORY_LIMIT || /[\r\0]/.test(patch)) return [];
  const lines = patch.split('\n');
  if (lines.at(-1) === '') lines.pop();
  let pos = 0;
  if (lines[0]?.startsWith('--- ')) {
    if (lines[pos++] !== '--- a/' + path || lines[pos++] !== '+++ b/' + path) return [];
  }
  const chunks: Checkpoint[] = [];
  let last = 0, offset = 0;
  while (pos < lines.length) {
    const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?: .*)?$/.exec(lines[pos++]);
    if (!match) return [];
    const start = Number(match[1]), left = Number(match[2] ?? 1);
    const line = Number(match[3]), right = Number(match[4] ?? 1);
    if (!left || !right || !start || line <= last || line - start !== offset ||
        !Number.isSafeInteger(start + left) || !Number.isSafeInteger(line + right)) return [];
    const before: string[] = [], after: string[] = [];
    let added = false;
    while (before.length < left || after.length < right) {
      const item = lines[pos++];
      if (!item || ![' ', '+', '-'].includes(item[0])) return [];
      if (item[0] !== '+') before.push(item.slice(1));
      if (item[0] !== '-') after.push(item.slice(1));
      if (item[0] === '+') added = true;
      if (before.length > left || after.length > right) return [];
    }
    if (!added || after.join('\n') === before.join('\n')) return [];
    chunks.push({ line, before, after });
    last = line + right - 1;
    offset += right - left;
  }
  return chunks;
}

// Keep the original line ending, final newline, and all unrelated bytes.
// Require a unique postimage at the recorded position, including context.
export function restoreText(content: string, { line, before, after }: Checkpoint): string {
  if (/[\0\uFFFD]/.test(content) || /\r(?!\n)/.test(content) || (content.includes('\r') && /(^|[^\r])\n/.test(content))) {
    throw new Error('This file needs a manual review of its encoding or line endings.');
  }
  const eol = content.includes('\r') ? '\r\n' : '\n';
  const lines = content.split(eol);
  const start = line - 1;
  const end = start + after.length;
  if (end > lines.length - Number(content.endsWith(eol)) || after.some((s, i) => s !== lines[start + i])) {
    throw new Error('These lines or their context changed. Review the file manually.');
  }
  const haystack = eol + content + (content.endsWith(eol) ? '' : eol);
  const needle = eol + after.join(eol) + eol;
  if (haystack.indexOf(needle) !== haystack.lastIndexOf(needle)) {
    throw new Error('These lines appear more than once. Review the file manually.');
  }
  const result = lines.slice(0, start).concat(before, lines.slice(end)).join(eol);
  if (new TextEncoder().encode(result).length > HISTORY_LIMIT) throw new Error('The restored file exceeds the Local History size limit.');
  return result;
}

type RecordEdit = { path: string; time: number; patch?: string; truncated?: boolean };

// A matching postimage alone cannot assign ownership when another edit has
// since touched this region or omitted its detail. Allow disjoint changes.
export function contested(chunk: Checkpoint, edit: RecordEdit, owners: Iterable<{ edits: RecordEdit[] }>) {
  for (const owner of owners) {
    for (const e of owner.edits) {
      if (e === edit || e.time < edit.time) continue;
      const other = checkpoints(e.patch, e.path);
      // A deletion can remove these lines and shift an unrelated copy into
      // the very same position. Never assign it to the original author,
      // even when the new text at that location is unique and identical.
      if (e.truncated || !other.length || other.some(h => h.line < chunk.line + chunk.after.length &&
          (h.before.length !== h.after.length || chunk.line < h.line + h.after.length))) return true;
    }
  }
  return false;
}
