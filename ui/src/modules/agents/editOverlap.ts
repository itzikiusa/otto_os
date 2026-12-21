import { getCollator } from '../../lib/intlCache.ts';
import type { Repo, Session, Turn, TurnItem } from '../../lib/api/types';

type Edit = { path: string; time: number; patch?: string; turn: string; tool: string; truncated?: boolean; source: object };
type Span = { start: number; end: number };
type Owner = { session: Session; edits: Edit[] };
type Input = {
  transcript?: (id: string) => readonly Turn[] | undefined;
  runtime?: (id: string) => readonly TurnItem[] | undefined;
};
type File = { path: string; checkout: string; owners: Map<string, Owner> };
export const EDIT_MINUTES = 15;

// Only the added runs of a complete unified hunk have positive line
// coordinates in its result. Shared context, removed lines and generated
// replacement snippets cannot establish which lines both agents wrote.
export function addedRanges(patch?: string): Span[] {
  if (!patch) return [];
  const spans: Span[] = [];
  let left = 0, right = 0, line = 0, more = false, headers = 0;
  for (const text of patch.split('\n')) {
    if (!left && !right) {
      if (text.startsWith('+++ ') && ++headers > 1) return [];
      if (!text.startsWith('@@')) continue;
      const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(text);
      if (!match) return [];
      left = Number(match[2] ?? '1');
      right = Number(match[4] ?? '1');
      line = Number(match[3]);
      if (!Number.isSafeInteger(line + right) || (right && !line)) return [];
      more = false;
      continue;
    }
    if (text.startsWith('\\ No newline')) continue;
    if (text.startsWith('+')) {
      if (more) spans[spans.length - 1].end = line;
      else spans.push({ start: line, end: line });
      right--;
      line++;
      more = true;
    } else if (text.startsWith('-')) left--;
    else if (text.startsWith(' ')) { left--; right--; line++; more = false; }
    else return [];
    if (left < 0 || right < 0) return [];
  }
  return left || right ? [] : spans;
}

// A streaming reply can change every frame. A settled tool result is
// immutable and may be large, so parse it once while its store holds it.
const parsed = new WeakMap<object, Span[]>();
function ranges(edit: Edit): Span[] {
  if (!edit.patch) return [];
  let spans = parsed.get(edit.source);
  if (!spans) {
    spans = addedRanges(edit.patch);
    parsed.set(edit.source, spans);
  }
  return spans;
}

// Sweep the sorted runs once. The run reaching furthest right is enough
// until a second owner intersects it. Each file produces one notice.
function overlap(owners: Owner[]): Span | null {
  const runs = owners.flatMap((o, id) => o.edits.flatMap(e => ranges(e).map(r => ({ ...r, id }))));
  runs.sort((a, b) => a.start - b.start);
  let prev = runs[0];
  for (const run of runs) {
    if (run.id !== prev.id && run.start <= prev.end) return { start: run.start, end: Math.min(prev.end, run.end) };
    if (run.end > prev.end) prev = run;
  }
  return null;
}

// A path must resolve inside a known local checkout, or the same exact
// working folder when Git metadata isn't loaded. Never guess a symlink,
// collapse '..', fold case, or join on a basename, branch or remote URL.
function clean(path: string): string {
  if (!path || /[\u0000-\u001f]/.test(path) || path.startsWith('//')) return '';
  const parts = path.split('/').filter(p => p && p !== '.');
  return parts.includes('..') ? '' : '/' + parts.join('/');
}

function* recorded(turns: readonly Turn[], items: readonly TurnItem[], since: number): Generator<Edit> {
  for (const turn of turns) {
    const time = Date.parse(turn.ts ?? '');
    if (turn.role !== 'assistant' || !(time >= since)) continue;
    for (const b of turn.blocks) {
      if (b.kind !== 'tool_call' || (b.tool !== 'edit' && b.tool !== 'write') || !b.result?.ok) continue;
      const input = b.input as { file_path?: unknown; path?: unknown } | null;
      const path = b.result.file_path || input?.file_path || input?.path;
      if (typeof path !== 'string' || !path) continue;
      yield { path, time, turn: turn.id, tool: b.id, truncated: b.result.truncated, source: b.result, patch: b.result.elided ? undefined : b.result.patch ?? undefined };
    }
  }
  for (const item of items) {
    if (item.type !== 'file_change' || !item.turn_id || item.status !== 'completed' || item.error || item.parent_item_id) continue;
    const time = Date.parse(item.completed_at ?? item.updated_at);
    if (time >= since && item.file_name) yield { path: item.file_name, time, turn: item.turn_id, tool: item.id, source: item, patch: item.detail_omitted ? undefined : item.diff_str };
  }
}

export function localEditFiles(
  rows: readonly { session: Session; stale: boolean }[], repos: readonly Pick<Repo, 'workspace_id' | 'path'>[], records: Input, now: number, since = 0,
) {
  const files = new Map<string, File>();
  let loaded = 0;
  for (const { session: s, stale } of rows) {
    if (stale || s.kind !== 'agent' || s.archived || s.live === false || s.connection_id || s.status === 'exited' || s.status === 'reconnectable') continue;
    const structured = s.meta?.runtime === 'structured';
    const turns = structured ? undefined : records.transcript?.(s.id);
    const items = structured ? records.runtime?.(s.id) : undefined;
    if (!turns && !items) continue;
    const cwd = typeof s.meta?.nested_cwd === 'string' ? s.meta.nested_cwd : s.cwd;
    const dir = cwd.startsWith('/') && clean(cwd);
    if (!dir || dir === '/') continue;
    loaded++;
    let checkout = '';
    for (const repo of repos) {
      if (repo.workspace_id !== s.workspace_id || !repo.path.startsWith('/')) continue;
      const root = clean(repo.path);
      if (root.length > checkout.length && (dir === root || dir.startsWith(root + '/'))) checkout = root;
    }
    checkout ||= dir;
    const owner = s.provider_session_id ? JSON.stringify([s.meta?.nested_provider ?? s.provider, s.provider_session_id]) : s.id;
    const created = Date.parse(s.created_at);
    for (const edit of recorded(turns ?? [], items ?? [], Math.max(since, created))) {
      if (edit.time > now || edit.path.startsWith('~/')) continue;
      const path = clean(edit.path.startsWith('/') ? edit.path : dir + '/' + edit.path);
      if (!path.startsWith(checkout + '/')) continue;
      const key = JSON.stringify([s.workspace_id, checkout, path]);
      const file: File = files.get(key) ?? { path, checkout, owners: new Map() };
      const entry = file.owners.get(owner) ?? { session: s, edits: [] as Edit[] };
      entry.edits.push(edit);
      file.owners.set(owner, entry);
      files.set(key, file);
    }
  }
  return { loaded, files };
}

const EDIT_OVERLAP_COLLATOR = getCollator();

export function sharedEdits(
  rows: readonly { session: Session; stale: boolean }[], repos: readonly Pick<Repo, 'workspace_id' | 'path'>[], records: Input, now: number,
) {
  const { loaded, files } = localEditFiles(rows, repos, records, now, now - EDIT_MINUTES * 60_000);
  const shared = [];
  for (const [key, file] of files) {
    if (file.owners.size < 2) continue;
    const owners = [...file.owners.values()];
    shared.push({ key, path: file.path, checkout: file.checkout, owners, range: overlap(owners) });
  }
  shared.sort((a, b) => Number(!!b.range) - Number(!!a.range) || EDIT_OVERLAP_COLLATOR.compare(a.path, b.path));
  return { loaded, shared };
}
