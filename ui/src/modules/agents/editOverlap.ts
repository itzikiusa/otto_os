import { getCollator } from '../../lib/intlCache.ts';
import type { Repo, Session, Turn, TurnItem } from '../../lib/api/types';

export type PatchGapReason =
  | 'binary_file'
  | 'renamed_path'
  | 'elided_patch'
  | 'truncated_patch'
  | 'missing_patch'
  | 'malformed_patch'
  | 'delete_only_hunk';

export type OverlapStatus = 'overlap' | 'disjoint' | 'unprovable';

export interface OverlapAssessment {
  status: OverlapStatus;
  range: Span | null;
  reasons: PatchGapReason[];
  explanation: string;
}

type Edit = {
  path: string;
  time: number;
  patch?: string;
  turn: string;
  tool: string;
  truncated?: boolean;
  elided?: boolean;
  source: object;
};
type Span = { start: number; end: number };
type Owner = { session: Session; edits: Edit[] };
type Input = {
  transcript?: (id: string) => readonly Turn[] | undefined;
  runtime?: (id: string) => readonly TurnItem[] | undefined;
};
type File = { path: string; checkout: string; owners: Map<string, Owner> };
export const EDIT_MINUTES = 15;

const BINARY_PATCH_RE = /(?:^|\n)(?:Binary files |GIT binary patch\b)/;
const RENAME_META_RE = /(?:^|\n)(?:rename from |rename to |copy from |copy to |similarity index )/;

function hasRenamedHeaders(patch: string): boolean {
  let oldPath: string | null = null;
  let newPath: string | null = null;
  for (const line of patch.split('\n')) {
    if (line.startsWith('--- ')) {
      const p = line.slice(4).trim().replace(/^a\//, '');
      if (p && p !== '/dev/null') oldPath = p;
    } else if (line.startsWith('+++ ')) {
      const p = line.slice(4).trim().replace(/^b\//, '');
      if (p && p !== '/dev/null') newPath = p;
      break;
    }
  }
  return Boolean(oldPath && newPath && oldPath !== newPath);
}

function isValidDeleteOnlyUnifiedPatch(patch: string): boolean {
  let left = 0, right = 0, hunks = 0, removed = 0, added = 0, headers = 0;
  for (const text of patch.split('\n')) {
    if (!left && !right) {
      if (text.startsWith('+++ ') && ++headers > 1) return false;
      if (!text.startsWith('@@')) continue;
      const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(text);
      if (!match) return false;
      left = Number(match[2] ?? '1');
      right = Number(match[4] ?? '1');
      hunks++;
      continue;
    }
    if (text.startsWith('\\ No newline')) continue;
    if (text.startsWith('+')) { right--; added++; }
    else if (text.startsWith('-')) { left--; removed++; }
    else if (text.startsWith(' ')) { left--; right--; }
    else return false;
    if (left < 0 || right < 0) return false;
  }
  return !left && !right && hunks > 0 && added === 0 && removed > 0;
}

/** Classify why an individual edit cannot prove exact line coordinates, if at all. */
export function editPatchGapReason(edit: Pick<Edit, 'patch' | 'truncated' | 'elided'>): PatchGapReason | null {
  if (edit.elided) return 'elided_patch';
  if (!edit.patch || !edit.patch.trim()) return 'missing_patch';
  if (BINARY_PATCH_RE.test(edit.patch)) return 'binary_file';
  if (RENAME_META_RE.test(edit.patch) || hasRenamedHeaders(edit.patch)) return 'renamed_path';
  if (edit.truncated) return 'truncated_patch';
  const spans = addedRanges(edit.patch);
  if (spans.length === 0) {
    return isValidDeleteOnlyUnifiedPatch(edit.patch) ? 'delete_only_hunk' : 'malformed_patch';
  }
  return null;
}

const GAP_PHRASE: Record<PatchGapReason, string> = {
  binary_file: 'a binary file diff has no line hunks',
  renamed_path: 'the patch includes a renamed or copied path',
  elided_patch: 'patch detail was omitted from the live record',
  truncated_patch: 'a patch was truncated before the end of the diff',
  missing_patch: 'no unified patch was recorded for one or more edits',
  malformed_patch: 'available patch hunks are incomplete or span multiple files',
  delete_only_hunk: 'a deletion-only hunk has no added post-edit line numbers to compare',
};

export function formatOverlapExplanation(status: OverlapStatus, range: Span | null, reasons: readonly PatchGapReason[]): string {
  if (status === 'overlap' && range) {
    return range.start === range.end
      ? `Confirmed overlap on line ${range.start} from recorded patches.`
      : `Confirmed overlap on lines ${range.start}–${range.end} from recorded patches.`;
  }
  if (status === 'disjoint') {
    return 'Recorded patches modify separate lines in this file.';
  }
  const phrases = reasons.map((r) => GAP_PHRASE[r]);
  if (phrases.length === 0) return 'Overlap cannot be proven from the available patch data.';
  if (phrases.length === 1) return `Overlap cannot be proven because ${phrases[0]}.`;
  const last = phrases[phrases.length - 1];
  return `Overlap cannot be proven because ${phrases.slice(0, -1).join('; ')} and ${last}.`;
}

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
  if (!edit.patch || edit.elided) return [];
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

/** Three-way overlap proof: confirmed hunk overlap, proven disjoint lines,
 *  or unprovable due to missing/omitted/truncated/binary/renamed patches. */
function assessOverlap(owners: Owner[]): OverlapAssessment {
  const hit = overlap(owners);
  if (hit) {
    return {
      status: 'overlap',
      range: hit,
      reasons: [],
      explanation: formatOverlapExplanation('overlap', hit, []),
    };
  }
  const seen = new Set<PatchGapReason>();
  for (const o of owners) {
    for (const e of o.edits) {
      const gap = editPatchGapReason(e);
      if (gap) seen.add(gap);
    }
  }
  if (seen.size > 0) {
    const reasons = [...seen];
    return {
      status: 'unprovable',
      range: null,
      reasons,
      explanation: formatOverlapExplanation('unprovable', null, reasons),
    };
  }
  return {
    status: 'disjoint',
    range: null,
    reasons: [],
    explanation: formatOverlapExplanation('disjoint', null, []),
  };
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
      yield {
        path,
        time,
        turn: turn.id,
        tool: b.id,
        truncated: b.result.truncated,
        elided: b.result.elided,
        source: b.result,
        patch: b.result.elided ? undefined : b.result.patch ?? undefined,
      };
    }
  }
  for (const item of items) {
    if (item.type !== 'file_change' || !item.turn_id || item.status !== 'completed' || item.error || item.parent_item_id) continue;
    const time = Date.parse(item.completed_at ?? item.updated_at);
    if (time >= since && item.file_name) {
      yield {
        path: item.file_name,
        time,
        turn: item.turn_id,
        tool: item.id,
        elided: item.detail_omitted,
        source: item,
        patch: item.detail_omitted ? undefined : item.diff_str,
      };
    }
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
const STATUS_RANK: Record<OverlapStatus, number> = { overlap: 0, unprovable: 1, disjoint: 2 };

export function sharedEdits(
  rows: readonly { session: Session; stale: boolean }[], repos: readonly Pick<Repo, 'workspace_id' | 'path'>[], records: Input, now: number,
) {
  const since = now - EDIT_MINUTES * 60_000;
  const { loaded, files } = localEditFiles(rows, repos, records, now, since);
  const shared = [];
  for (const [key, file] of files) {
    if (file.owners.size < 2) continue;
    const owners = [...file.owners.values()];
    const assessment = assessOverlap(owners);
    shared.push({ key, path: file.path, checkout: file.checkout, owners, range: assessment.range, overlap: assessment });
  }
  shared.sort(
    (a, b) =>
      STATUS_RANK[a.overlap.status] - STATUS_RANK[b.overlap.status] ||
      EDIT_OVERLAP_COLLATOR.compare(a.path, b.path),
  );
  return { loaded, shared, windowMinutes: EDIT_MINUTES, since, until: now };
}
