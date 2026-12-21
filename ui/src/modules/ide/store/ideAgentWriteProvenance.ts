// Production agent file-write provenance ingestion for IDE save conflicts (OT-16.01).
// Listens to live session events (`agent_runtime_event` completed `file_change` items,
// `transcript_appended` completed `write`/`edit` tool calls, and explicit agent-write
// records) and binds verified disk revisions strictly to `(target, path, revisionSha256, sessionId)`.
// Never guesses from active workspace sessions — unrelated disk edits stay external/unverified.

import type { LiveEvent, LiveSource } from '../../../lib/live.ts';
import type { Turn, TurnItem } from '../../../lib/api/types';
import {
  clearAgentFileWrites,
  lookupAgentFileWrite,
  recordAgentFileWrite,
  type AgentSessionHint,
  type AgentWriteProvenanceRecord,
  type ConflictTargetHint,
} from './ideConflictOrigin.ts';

export { resolveConflictOriginForFile } from './ideConflictOrigin.ts';

function normalizeEditorLf(text: string): string {
  return text.indexOf('\r') >= 0 ? text.replace(/\r\n?/g, '\n') : text;
}

async function sha256HexOfText(text: string): Promise<string | null> {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) return null;
  const bytes = new TextEncoder().encode(text);
  const digest = await subtle.digest('SHA-256', bytes);
  return Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, '0')).join('');
}

export interface AgentWriteSessionHint extends AgentSessionHint {
  cwd?: string | null;
}

export interface PendingAgentFileWrite {
  writeId: string;
  targetKey: string;
  path: string;
  sessionId: string;
  sessionTitle: string | null;
  provider: string | null;
  fullContent?: string;
  oldStr?: string;
  newStr?: string;
  addedLines?: string[];
  removedLines?: string[];
  recordedAt: number;
}

export interface AgentWriteIngestionContext {
  target: ConflictTargetHint;
  sessions?: readonly AgentWriteSessionHint[] | null;
  resolvePath?: (rawPath: string) => string;
  readDiskFile?: (resolvedPath: string) => Promise<{ content: string; sha256: string } | null>;
}

const MAX_PENDING_PER_FILE = 8;
const MAX_PENDING_FILES = 200;
const pendingWritesByFile = new Map<string, PendingAgentFileWrite[]>();
const consumedWriteIds = new Set<string>();

function targetKeyOf(target: string | ConflictTargetHint): string {
  if (typeof target === 'string') return target;
  return `${target.kind}:${target.connection_id ?? ''}:${target.root}`;
}

function normPath(path: string): string {
  return path.replace(/\\/g, '/').replace(/\/+/g, '/').replace(/\/+$/, '') || '/';
}

function pendingKey(targetKey: string, path: string): string {
  return `${targetKey}\0${normPath(path)}`;
}

function resolveEventPath(
  rawPath: string,
  target: ConflictTargetHint,
  sessionCwd: string | null | undefined,
  resolvePath?: (p: string) => string,
): string {
  const trimmed = rawPath.trim();
  if (!trimmed) return '';
  if (trimmed.startsWith('/') || /^[A-Za-z]:[\\/]/.test(trimmed) || /^file:/i.test(trimmed)) {
    return normPath(resolvePath ? resolvePath(trimmed) : trimmed);
  }
  const base = (sessionCwd || target.root || '').replace(/\\/g, '/').replace(/\/+$/, '');
  const joined = base ? `${base}/${trimmed.replace(/^\/+/, '')}` : trimmed;
  return normPath(resolvePath ? resolvePath(joined) : joined);
}

function parsePatchLines(patch: string | null | undefined): { addedLines: string[]; removedLines: string[] } {
  const addedLines: string[] = [];
  const removedLines: string[] = [];
  if (!patch) return { addedLines, removedLines };
  const lines = normalizeEditorLf(patch).split('\n');
  for (let i = 0; i < lines.length; i++) {
    const ln = lines[i];
    if (ln.startsWith('+++') || ln.startsWith('---') || ln.startsWith('@@')) continue;
    if (ln.startsWith('+')) addedLines.push(ln.slice(1));
    else if (ln.startsWith('-')) removedLines.push(ln.slice(1));
  }
  return { addedLines, removedLines };
}

function extractToolInputPath(input: unknown, resultPath?: string | null): string | null {
  if (typeof resultPath === 'string' && resultPath.trim()) return resultPath.trim();
  if (input && typeof input === 'object' && !Array.isArray(input)) {
    const rec = input as Record<string, unknown>;
    for (const k of ['file_path', 'path', 'target_file']) {
      if (typeof rec[k] === 'string' && rec[k].trim()) return rec[k].trim();
    }
  }
  return null;
}

function findSessionHint(
  sessions: readonly AgentWriteSessionHint[] | null | undefined,
  sessionId: string,
): AgentWriteSessionHint | undefined {
  if (!Array.isArray(sessions)) return undefined;
  return sessions.find((s) => s.id === sessionId);
}

function sessionMatchesTarget(
  session: AgentWriteSessionHint | undefined,
  target: ConflictTargetHint,
  resolvedPath: string,
): boolean {
  if (!target.root) return false;
  if (session?.workspace_id && target.workspace_id && session.workspace_id !== target.workspace_id) {
    return false;
  }
  const normRoot = normPath(target.root);
  if (resolvedPath === normRoot || resolvedPath.startsWith(`${normRoot}/`)) return true;
  if (session?.cwd) {
    const normCwd = normPath(session.cwd);
    if (normCwd === normRoot || normCwd.startsWith(`${normRoot}/`) || normRoot.startsWith(`${normCwd}/`)) {
      return true;
    }
  }
  return false;
}

function storePendingWrite(entry: PendingAgentFileWrite): void {
  if (consumedWriteIds.has(entry.writeId)) return;
  const key = pendingKey(entry.targetKey, entry.path);
  const existing = pendingWritesByFile.get(key) ?? [];
  const next = [entry, ...existing.filter((w) => w.writeId !== entry.writeId)].slice(0, MAX_PENDING_PER_FILE);
  pendingWritesByFile.delete(key);
  pendingWritesByFile.set(key, next);
  while (pendingWritesByFile.size > MAX_PENDING_FILES) {
    const oldest = pendingWritesByFile.keys().next().value;
    if (oldest === undefined) break;
    pendingWritesByFile.delete(oldest);
  }
}

function consumePendingWrite(targetKey: string, path: string, writeId: string): void {
  consumedWriteIds.add(writeId);
  if (consumedWriteIds.size > 1000) {
    const first = consumedWriteIds.values().next().value;
    if (first !== undefined) consumedWriteIds.delete(first);
  }
  const key = pendingKey(targetKey, path);
  const list = pendingWritesByFile.get(key);
  if (!list) return;
  const rest = list.filter((w) => w.writeId !== writeId);
  if (rest.length === 0) pendingWritesByFile.delete(key);
  else pendingWritesByFile.set(key, rest);
}

function countOccurrences(haystack: string, needle: string): number {
  if (!needle) return 0;
  let count = 0;
  let idx = 0;
  while ((idx = haystack.indexOf(needle, idx)) >= 0) {
    count += 1;
    idx += needle.length;
  }
  return count;
}

function candidateMatchesDiskContent(
  cand: PendingAgentFileWrite,
  diskContent: string,
  baseContent?: string | null,
): boolean {
  const diskLf = normalizeEditorLf(diskContent);
  const baseLf = typeof baseContent === 'string' ? normalizeEditorLf(baseContent) : null;

  if (cand.fullContent !== undefined) {
    return diskLf === normalizeEditorLf(cand.fullContent);
  }

  if (cand.newStr !== undefined) {
    const nextStr = normalizeEditorLf(cand.newStr);
    const oldStr = cand.oldStr !== undefined ? normalizeEditorLf(cand.oldStr) : '';
    if (nextStr.length > 0 && !diskLf.includes(nextStr)) return false;
    if (baseLf !== null && oldStr.length > 0) {
      if (baseLf.includes(oldStr)) {
        const appliedOnce = baseLf.replace(oldStr, nextStr);
        if (appliedOnce === diskLf) return true;
        const appliedAll = baseLf.split(oldStr).join(nextStr);
        if (appliedAll === diskLf) return true;
        // Require the replacement reduced oldStr when oldStr is not contained in nextStr,
        // and reject unrelated edits that altered other lines without matching the replacement.
        if (!nextStr.includes(oldStr) && countOccurrences(diskLf, oldStr) >= countOccurrences(baseLf, oldStr)) {
          return false;
        }
        return false;
      }
    }
    if (oldStr.length > 0 && !nextStr.includes(oldStr) && diskLf.includes(oldStr)) {
      return false;
    }
    return nextStr.length > 0 || oldStr.length > 0;
  }

  const added = cand.addedLines ?? [];
  const removed = cand.removedLines ?? [];
  if (added.length === 0 && removed.length === 0) return false;
  const diskLines = new Set(diskLf.split('\n'));
  for (let i = 0; i < added.length; i++) {
    if (!diskLines.has(added[i])) return false;
  }
  if (baseLf !== null) {
    const addedSet = new Set(added);
    const baseLines = baseLf.split('\n');
    const diskArr = diskLf.split('\n');
    for (let i = 0; i < removed.length; i++) {
      const rem = removed[i];
      if (addedSet.has(rem)) continue;
      const baseCount = baseLines.filter((l) => l === rem).length;
      const diskCount = diskArr.filter((l) => l === rem).length;
      if (baseCount > 0 && diskCount >= baseCount) return false;
    }
  }
  return true;
}

interface ExtractedWriteSpec {
  writeId: string;
  sessionId: string;
  sessionTitle?: string | null;
  provider?: string | null;
  rawPath: string;
  explicitSha256?: string | null;
  fullContent?: string;
  oldStr?: string;
  newStr?: string;
  diffStr?: string | null;
  recordedAt: number;
}

function extractWritesFromEvent(ev: LiveEvent): ExtractedWriteSpec[] {
  const out: ExtractedWriteSpec[] = [];
  const now = Date.now();

  if (ev.type === 'ide_agent_file_written' || ev.type === 'agent_file_written') {
    const sid = typeof ev.session_id === 'string' ? ev.session_id.trim() : '';
    const rawPath = typeof ev.path === 'string' ? ev.path.trim() : '';
    const rev = typeof ev.revision_sha256 === 'string'
      ? ev.revision_sha256.trim()
      : typeof ev.sha256 === 'string'
        ? ev.sha256.trim()
        : '';
    if (sid && rawPath && rev) {
      out.push({
        writeId: `direct:${sid}:${rawPath}:${rev}`,
        sessionId: sid,
        sessionTitle: typeof ev.session_title === 'string' ? ev.session_title : null,
        provider: typeof ev.provider === 'string' ? ev.provider : null,
        rawPath,
        explicitSha256: rev,
        recordedAt: now,
      });
    }
    return out;
  }

  if (ev.type === 'agent_runtime_event' && ev.event && typeof ev.event === 'object') {
    const inner = ev.event as { session_id?: unknown; type?: unknown; turn_item?: unknown };
    if (inner.type !== 'turn_item.updated' || typeof inner.session_id !== 'string' || !inner.turn_item || typeof inner.turn_item !== 'object') {
      return out;
    }
    const item = inner.turn_item as TurnItem & { sha256?: unknown; revision_sha256?: unknown; content?: unknown };
    if (item.type !== 'file_change' || item.status !== 'completed' || item.error || !item.file_name) {
      return out;
    }
    const explicitSha = typeof item.revision_sha256 === 'string'
      ? item.revision_sha256.trim()
      : typeof item.sha256 === 'string'
        ? item.sha256.trim()
        : null;
    out.push({
      writeId: `rt:${inner.session_id}:${item.id}`,
      sessionId: inner.session_id,
      rawPath: item.file_name,
      explicitSha256: explicitSha || null,
      fullContent: typeof item.content === 'string' ? item.content : undefined,
      oldStr: typeof item.old_str === 'string' ? item.old_str : undefined,
      newStr: typeof item.new_str === 'string' ? item.new_str : undefined,
      diffStr: typeof item.diff_str === 'string' ? item.diff_str : null,
      recordedAt: now,
    });
    return out;
  }

  if (ev.type === 'transcript_appended' && typeof ev.session_id === 'string' && Array.isArray(ev.turns)) {
    const sid = ev.session_id;
    const turns = ev.turns as Turn[];
    for (let ti = 0; ti < turns.length; ti++) {
      const turn = turns[ti];
      if (!turn || !Array.isArray(turn.blocks)) continue;
      for (let bi = 0; bi < turn.blocks.length; bi++) {
        const block = turn.blocks[bi];
        if (!block || block.kind !== 'tool_call') continue;
        if (block.tool !== 'write' && block.tool !== 'edit') continue;
        if (!block.result || block.result.ok !== true) continue;
        const rawPath = extractToolInputPath(block.input, block.result.file_path);
        if (!rawPath) continue;
        const inputRec = block.input && typeof block.input === 'object' && !Array.isArray(block.input)
          ? (block.input as Record<string, unknown>)
          : {};
        const resultRec = block.result as unknown as Record<string, unknown>;
        const explicitSha = typeof resultRec.revision_sha256 === 'string'
          ? resultRec.revision_sha256.trim()
          : typeof resultRec.sha256 === 'string'
            ? resultRec.sha256.trim()
            : null;
        const fullContent = block.tool === 'write' && typeof inputRec.content === 'string'
          ? inputRec.content
          : undefined;
        const oldStr = typeof inputRec.old_string === 'string'
          ? inputRec.old_string
          : typeof inputRec.old_str === 'string'
            ? inputRec.old_str
            : undefined;
        const newStr = typeof inputRec.new_string === 'string'
          ? inputRec.new_string
          : typeof inputRec.new_str === 'string'
            ? inputRec.new_str
            : undefined;
        out.push({
          writeId: `tx:${sid}:${turn.id}:${bi}`,
          sessionId: sid,
          rawPath,
          explicitSha256: explicitSha || null,
          fullContent,
          oldStr,
          newStr,
          diffStr: block.result.patch ?? null,
          recordedAt: now,
        });
      }
    }
  }

  return out;
}

/**
 * Process a live agent write event (`agent_runtime_event`, `transcript_appended`,
 * or direct agent-write event). Records verified `(target, path, revisionSha256)`
 * provenance when the resulting disk revision can be confirmed.
 */
export async function ingestAgentWriteLiveEvent(
  ev: LiveEvent,
  ctx: AgentWriteIngestionContext,
): Promise<boolean> {
  const specs = extractWritesFromEvent(ev);
  if (specs.length === 0) return false;
  const targetKey = targetKeyOf(ctx.target);
  let recordedAny = false;

  for (let i = 0; i < specs.length; i++) {
    const spec = specs[i];
    const session = findSessionHint(ctx.sessions, spec.sessionId);
    const resolvedPath = resolveEventPath(spec.rawPath, ctx.target, session?.cwd, ctx.resolvePath);
    if (!resolvedPath || !sessionMatchesTarget(session, ctx.target, resolvedPath)) continue;

    const sessionTitle = spec.sessionTitle ?? session?.title ?? null;
    const provider = spec.provider ?? session?.provider ?? null;

    if (spec.explicitSha256) {
      recordAgentFileWrite({
        target: ctx.target,
        path: resolvedPath,
        revisionSha256: spec.explicitSha256,
        sessionId: spec.sessionId,
        sessionTitle,
        provider,
        recordedAt: spec.recordedAt,
      });
      consumedWriteIds.add(spec.writeId);
      recordedAny = true;
      continue;
    }

    const { addedLines, removedLines } = parsePatchLines(spec.diffStr);
    const pending: PendingAgentFileWrite = {
      writeId: spec.writeId,
      targetKey,
      path: resolvedPath,
      sessionId: spec.sessionId,
      sessionTitle,
      provider,
      fullContent: spec.fullContent,
      oldStr: spec.oldStr,
      newStr: spec.newStr,
      addedLines: addedLines.length > 0 ? addedLines : undefined,
      removedLines: removedLines.length > 0 ? removedLines : undefined,
      recordedAt: spec.recordedAt,
    };
    storePendingWrite(pending);

    // If full written bytes are present, compute exact SHA-256 right away.
    if (spec.fullContent !== undefined) {
      const computedSha = await sha256HexOfText(spec.fullContent);
      if (computedSha) {
        recordAgentFileWrite({
          target: ctx.target,
          path: resolvedPath,
          revisionSha256: computedSha,
          sessionId: spec.sessionId,
          sessionTitle,
          provider,
          recordedAt: spec.recordedAt,
        });
        consumePendingWrite(targetKey, resolvedPath, spec.writeId);
        recordedAny = true;
        continue;
      }
    }

    // Otherwise probe the current disk revision if a reader is wired and verify content match.
    if (ctx.readDiskFile) {
      try {
        const disk = await ctx.readDiskFile(resolvedPath);
        if (disk && disk.sha256 && candidateMatchesDiskContent(pending, disk.content)) {
          recordAgentFileWrite({
            target: ctx.target,
            path: resolvedPath,
            revisionSha256: disk.sha256,
            sessionId: spec.sessionId,
            sessionTitle,
            provider,
            recordedAt: spec.recordedAt,
          });
          consumePendingWrite(targetKey, resolvedPath, spec.writeId);
          recordedAny = true;
        }
      } catch {
        /* leave pending for synchronous reconciliation when disk content is read during conflict */
      }
    }
  }

  return recordedAny;
}

/**
 * Synchronously reconcile any pending agent write events for `(target, path)` against
 * the observed disk file content + SHA-256 (e.g. during a 409 save conflict or disk-change
 * check). Promotes only a verified match into `recordAgentFileWrite` and consumes it so
 * later unrelated disk edits fall back to external/unverified.
 */
export function reconcileAgentWriteWithDisk(opts: {
  target: ConflictTargetHint;
  path: string;
  diskContent: string;
  diskSha256: string;
  baseContent?: string | null;
  sessions?: readonly AgentWriteSessionHint[] | null;
}): AgentWriteProvenanceRecord | null {
  const rev = opts.diskSha256.trim();
  if (!rev || !opts.path) return null;
  const resolved = normPath(opts.path);
  const existing = lookupAgentFileWrite(opts.target, resolved, rev);
  if (existing) return existing;

  const tKey = targetKeyOf(opts.target);
  const list = pendingWritesByFile.get(pendingKey(tKey, resolved));
  if (!list || list.length === 0) return null;

  for (let i = 0; i < list.length; i++) {
    const cand = list[i];
    if (!candidateMatchesDiskContent(cand, opts.diskContent, opts.baseContent)) continue;
    const session = findSessionHint(opts.sessions, cand.sessionId);
    recordAgentFileWrite({
      target: opts.target,
      path: resolved,
      revisionSha256: rev,
      sessionId: cand.sessionId,
      sessionTitle: cand.sessionTitle ?? session?.title ?? null,
      provider: cand.provider ?? session?.provider ?? null,
      recordedAt: cand.recordedAt,
    });
    consumePendingWrite(tKey, resolved, cand.writeId);
    return lookupAgentFileWrite(opts.target, resolved, rev);
  }
  return null;
}

/**
 * Attach production live-event provenance ingestion to `appLive` (or a test `LiveRegistry`).
 */
export function attachIdeAgentWriteProvenance(
  source: Pick<LiveSource, 'on'>,
  getCtx: () => AgentWriteIngestionContext,
): () => void {
  return source.on(
    ['agent_runtime_event', 'transcript_appended', 'ide_agent_file_written', 'agent_file_written'],
    (ev) => {
      void ingestAgentWriteLiveEvent(ev, getCtx());
    },
  );
}

export function clearPendingAgentWrites(target?: string | ConflictTargetHint): void {
  if (target === undefined) {
    pendingWritesByFile.clear();
    consumedWriteIds.clear();
    clearAgentFileWrites();
    return;
  }
  const prefix = `${targetKeyOf(target)}\0`;
  for (const key of pendingWritesByFile.keys()) {
    if (key.startsWith(prefix)) pendingWritesByFile.delete(key);
  }
  clearAgentFileWrites(target);
}
