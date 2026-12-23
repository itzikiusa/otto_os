import { getDateTimeFormat } from '../../lib/intlCache.ts';
import { runtimeWorks } from '../../lib/runtimeAgents.ts';
// Keep this view local to the loaded conversation. Only return numeric evidence
// and known labels. In particular, never keep commands, patches or tool output.
import type { ProviderTurn, RuntimeSession, Turn, TurnItem } from '../../lib/api/types';
import type { sessionOverview } from './agentsInbox';
import { editSource } from './editReference.ts';

export type WorkRow = ReturnType<typeof sessionOverview>[number];
export type WorkRuntime = {
  get(id: string): RuntimeSession | null;
  loadOne(id: string): Promise<RuntimeSession>;
  interrupt(id: string): Promise<{ interrupted: boolean; background_tasks?: number } | undefined>;
  reopen(id: string): Promise<RuntimeSession>;
};

export function workState(row: WorkRow, runtime?: RuntimeSession | null) {
  const s = row.session;
  if (s.archived || s.status === 'exited' || s.status === 'reconnectable' || s.live === false ||
    runtime?.status === 'closed') return 'Stopped';
  if (row.stale) return 'Unknown';
  if (s.meta?.runtime === 'structured' && (!runtime || runtime.id !== s.id || runtime.workspace_id !== s.workspace_id)) return 'Unknown';
  if (row.kind === 'needs' || runtime?.status === 'awaiting_permission') return 'Waiting';
  if (runtime && runtimeWorks(runtime)) return 'Active';
  if (runtime?.background_tasks?.length) return 'Background work';
  if (runtime && typeof runtime.meta?.resume_at === 'string' &&
    Number.isFinite(Date.parse(runtime.meta.resume_at))) return 'Scheduled';
  if (runtime?.status === 'dormant') return 'Stopped';
  if (!runtime && row.kind === 'working') return 'Active';
  if (runtime?.last_turn_status === 'interrupted' || s.meta?.last_turn_status === 'interrupted') return 'Stopped';
  if (row.kind === 'failed' || runtime?.last_turn_status === 'failed') return 'Failed';
  if (runtime?.last_turn_status === 'completed') return 'Turn complete';
  return 'Idle';
}

export type WorkState = ReturnType<typeof workState>;

/** What the log prints for `state`: an idle session reads as its row does. */
export function workWord(state: WorkState, row: WorkRow): string {
  return state === 'Idle' && row.status === 'Quiet' ? 'Quiet' : state;
}

// Snapshot scalar values before confirmation. A live runtime projection
// may mutate in place while the user is still deciding what to do.
export function workTarget(t: RuntimeSession) {
  const start = t.meta?.last_turn_started_at;
  return {
    identity: JSON.stringify([t.id, t.workspace_id, t.created_by, t.title, t.status, t.provider,
      t.meta?.provider_slug, t.meta?.account_id, t.native_thread_id, t.cwd, t.parent_id, t.meta?.resume_at, start]),
    sequence: t.last_sequence,
    streaming: t.status === 'working' && !!start && Number.isFinite(Date.parse(start)),
  };
}

export function stillCurrent(target: ReturnType<typeof workTarget>, t: RuntimeSession) {
  // New output from the same running turn is fine. A different pending
  // approval, a dormant thread update or a sequence rollback needs review.
  return target.identity === workTarget(t).identity && Number.isSafeInteger(t.last_sequence) &&
    (t.last_sequence === target.sequence || (target.streaming && t.last_sequence > target.sequence));
}

function emptyGroup() {
  return { total: 0, waiting: 0, failed: 0, active: 0, stopped: 0, scheduled: 0, idle: 0, complete: 0, unknown: 0 };
}

/** Only directly delegated sessions in the visible overview contribute.
 *  A parent's own turn completion says nothing about those workers. */
export function workerCounts(entries: readonly { row: WorkRow; state: WorkState }[]) {
  const counts = new Map<string, ReturnType<typeof emptyGroup>>();
  const seen = new Set<string>();
  for (const { row, state } of entries) {
    const id = row.session.id;
    if (!row.parentId || !row.parentTitle || row.parentId === id || seen.has(id)) continue;
    seen.add(id);
    const group = counts.get(row.parentId) ?? emptyGroup();
    group.total++;
    if (state === 'Waiting') group.waiting++;
    if (state === 'Failed') group.failed++;
    if (state === 'Active' || state === 'Background work') group.active++;
    if (state === 'Stopped') group.stopped++;
    if (state === 'Scheduled') group.scheduled++;
    if (state === 'Idle') group.idle++;
    if (state === 'Turn complete') group.complete++;
    if (state === 'Unknown') group.unknown++;
    counts.set(row.parentId, group);
  }
  return counts;
}

const WORK_EV_FULL_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });

export function checkpoint(state: WorkState, row: WorkRow, runtime?: RuntimeSession | null, now = Date.now()) {
  switch (state) {
    case 'Scheduled': {
      const raw = String(runtime?.meta?.resume_at);
      const at = new Date(raw);
      const valid = !Number.isNaN(at.getTime());
      return 'Resume requested for ' + (valid ? WORK_EV_FULL_FMT.format(at) : raw) + (valid && at.getTime() <= now ? ' · Refresh to confirm start' : '');
    }
    case 'Waiting': return row.status === 'Question' ? 'Answer the question' : row.status === 'Approval' ? 'Review the approval' : 'Review the request';
    case 'Active':
    case 'Background work': return 'No checkpoint time recorded';
    case 'Stopped': return 'Review where work stopped';
    case 'Failed': return 'Review the failure';
    case 'Unknown': return 'Refresh to confirm';
    case 'Turn complete': return 'Verify the result';
    case 'Idle': return 'No active turn reported';
  }
}

type Delta = { added: number; removed: number; hunks: number };

// A complete single-file unified diff only. Leading +++ and --- inside a
// hunk are file content. Do not count either headers or incomplete snippets.
export function patchTotals(patch?: string | null): Delta | null {
  if (!patch || patch.length > 512 * 1024) return null;
  let left = 0, right = 0;
  const totals = { added: 0, removed: 0, hunks: 0 };
  for (const line of patch.split('\n')) {
    if (!left && !right) {
      if (!line || line.startsWith('\\ No newline')) continue;
      if (!totals.hunks && /^(?:--- |\+\+\+ |diff --git |index )/.test(line)) continue;
      const match = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/.exec(line);
      if (!match) return null;
      left = Number(match[1] ?? 1);
      right = Number(match[2] ?? 1);
      totals.hunks++;
    } else if (line.startsWith('\\ No newline')) continue;
    else if (line.startsWith('+')) { right--; totals.added++; }
    else if (line.startsWith('-')) { left--; totals.removed++; }
    else if (line.startsWith(' ')) { left--; right--; }
    else return null;
    if (left < 0 || right < 0) return null;
  }
  return !left && !right && totals.hunks && totals.added + totals.removed ? totals : null;
}

type Counts = { run: number; skipped: number; failed: number };

// Strict runner summaries are reported counts, never proof from an exit code.
// Several summaries in one stream may be nested or repeated, so don't sum them.
export function reportedTests(output?: string | null, runner?: string): Counts | null {
  if (!output || output.length > 256 * 1024) return null;
  const results: Counts[] = [];
  const rust = /^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;/gm;
  for (const m of output.matchAll(rust)) {
    if (runner && runner !== 'cargo' || (m[1] === 'ok') !== (+m[3] === 0)) return null;
    results.push({ run: +m[2] + +m[3], failed: +m[3], skipped: +m[4] });
  }
  const node = /^(?:ℹ|#) pass (\d+)\r?\n(?:ℹ|#) fail (\d+)\r?\n(?:ℹ|#) cancelled (\d+)\r?\n(?:ℹ|#) skipped (\d+)\r?$/gm;
  for (const m of output.matchAll(node)) {
    if (runner && runner !== 'node' && runner !== 'npm' || +m[3]) return null;
    results.push({ run: +m[1] + +m[2], failed: +m[2], skipped: +m[4] });
  }
  // Accept the simple terminal summaries only. Retries, collection errors,
  // pending cases and other categories have different counting semantics.
  const pytest = /^(?:=+ )?(\d+ (?:passed|failed|skipped)(?:, \d+ (?:passed|failed|skipped)){0,2}) in \d+(?:\.\d+)?s(?: =+)?\r?$/gm;
  const vitest = /^[ \t]*Tests[ \t]+(\d+ (?:passed|failed|skipped)(?: \| \d+ (?:passed|failed|skipped)){0,2}) \((\d+)\)\r?$/gm;
  for (const pattern of [pytest, vitest]) {
    for (const m of output.matchAll(pattern)) {
      if (runner && (pattern === pytest ? runner !== 'pytest' : runner !== 'vitest' && runner !== 'npm')) return null;
      const values = new Map<string, number>();
      for (const [, count, name] of m[1].matchAll(/(\d+) (\w+)/g)) {
        if (values.has(name)) return null;
        values.set(name, +count);
      }
      const failed = values.get('failed') ?? 0;
      const skipped = values.get('skipped') ?? 0;
      const run = (values.get('passed') ?? 0) + failed;
      if (m[2] && run + skipped !== +m[2]) return null;
      results.push({ run, failed, skipped });
    }
  }
  return results.length === 1 && Object.values(results[0]).every(Number.isSafeInteger) ? results[0] : null;
}

function runner(input: unknown) {
  if (typeof input !== 'string' || input.length > 2048 || /[\r\n;|&<>$`]/.test(input)) return null;
  const m = /^(cargo test|go test|node --test|npm test|npm run test(?::[\w-]+)?|pytest|vitest)(?:\s|$)/.exec(input.trim());
  return m ? m[1].split(' ')[0] : null;
}

type Source = { at: string | null; index: number; turn: number };
export type Edit = Source & { file: number | null; delta: Delta | null; source: symbol };
export type Test = Source & { runner: string; outcome: 'Stopped' | 'Failed' | 'Unknown' | 'Exit 0' | 'Reported success' | 'In progress'; exit?: number; counts: Counts | null };
export type Projection = { items: readonly TurnItem[]; turns: readonly ProviderTurn[]; lastSequence: number };

export function workEvidence(scope: { turns?: readonly Turn[]; projection?: Projection }, state: WorkState) {
  const files = new Map<string, number>();
  const edits: Edit[] = [];
  const tests: Test[] = [];
  const bounded = { skipped: false, bytes: 0 };
  function addFile(source: Source, event: object, path: unknown, diff?: string | null) {
    let file = null;
    if (typeof path === 'string' && path.trim()) {
      if (!files.has(path)) files.set(path, files.size + 1);
      file = files.get(path)!;
    }
    bounded.bytes += diff?.length ?? 0;
    edits.push({ ...source, source: editSource(event), file, delta: bounded.bytes <= 2_097_152 ? patchTotals(diff) : null });
  }
  function addTest(source: Source, command: unknown, output: string | null | undefined, outcome: Test['outcome'], exit?: number) {
    const label = runner(command);
    if (!label) return;
    bounded.bytes += output?.length ?? 0;
    const complete = outcome === 'Exit 0' || outcome === 'Failed' || outcome === 'Reported success';
    const counts = complete && bounded.bytes <= 2_097_152 ? reportedTests(output, label) : null;
    tests.push({ ...source, runner: label, outcome, exit: complete ? exit : undefined, counts });
  }
  // Prefer recent records and cap parsing even on a very long session.
  const limit = 500;
  const p = scope.projection;
  if (p) {
    const turns = new Map(p.turns.map(t => [t.id, t]));
    bounded.skipped = p.items.length > limit;
    for (const item of p.items.slice(-limit)) {
      if (!item.turn_id || item.parent_item_id) continue;
      const t = turns.get(item.turn_id);
      if (!t) continue;
      const event = { turn: t.ordinal, index: item.ordinal, at: item.completed_at ?? item.updated_at };
      if (item.type === 'file_change' && item.status === 'completed' && !item.error) {
        addFile(event, item, item.file_name, item.detail_omitted ? null : item.diff_str);
      } else if (item.type === 'command_execution') {
        const stopped = ['interrupted', 'cancelled'].includes(t.status) || ['interrupted', 'cancelled'].includes(item.status);
        const finished = item.status === 'completed' || item.status === 'failed';
        const failed = !!item.error || item.status === 'failed';
        const exit = finished && Number.isSafeInteger(item.exit_code) && !(failed && item.exit_code === 0)
          ? item.exit_code : undefined;
        const outcome = stopped ? 'Stopped'
          : failed ? 'Failed'
          : !finished ? state === 'Active' ? 'In progress' : 'Unknown'
          : exit === undefined ? 'Unknown' : exit === 0 ? 'Exit 0' : 'Failed';
        addTest(event, item.input, item.detail_omitted || exit === undefined ? null : item.output, outcome, exit);
      }
    }
  } else if (scope.turns) {
    const turns = scope.turns;
    let remaining = limit;
    for (let i = turns.length - 1; i >= 0; i--) {
      if (remaining <= 0) { bounded.skipped = true; break; }
      const t = turns[i];
      if (t.role !== 'assistant') continue;
      for (let j = t.blocks.length - 1; j >= 0; j--) {
        if (--remaining < 0) { bounded.skipped = true; break; }
        const b = t.blocks[j];
        if (b.kind !== 'tool_call') continue;
        const event = { turn: i + 1, index: j + 1, at: t.ts };
        const input = b.input as Record<string, unknown> | null;
        const result = b.result;
        const complete = result && !result.elided && !result.truncated;
        if (result?.ok && (b.tool === 'edit' || b.tool === 'write')) {
          addFile(event, result, result.file_path ?? input?.file_path ?? input?.path, complete ? result.patch : null);
        } else if (b.tool === 'shell') {
          addTest(event, input?.command, complete ? result.text : null,
            state === 'Stopped' ? 'Stopped' : !result ? 'Unknown' : result.ok ? 'Reported success' : 'Failed');
        }
      }
    }
    edits.reverse();
    tests.reverse();
  }
  const totals = edits.reduce((a, e) => ({
    added: a.added + (e.delta?.added ?? 0), removed: a.removed + (e.delta?.removed ?? 0),
    incomplete: a.incomplete || !e.delta, unknownFile: a.unknownFile || !e.file,
  }), { added: 0, removed: 0, incomplete: false, unknownFile: false });
  return { files: files.size, ...totals, edits, tests, limited: bounded.skipped, loaded: !!(p || scope.turns) };
}
