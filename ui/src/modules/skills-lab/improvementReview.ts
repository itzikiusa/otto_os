// Self-improvement governance & safety helpers (OT-33.18 .. OT-33.21).
// Re-exported by `skillGovernance.ts`.

import { loadErrorText } from '../../lib/loadError.ts';

export function fingerprintHex(input: string): string {
  let h1 = 0xdeadbeef ^ input.length;
  let h2 = 0x41c6ce57 ^ input.length;
  let h3 = 0x9e3779b9 ^ input.length;
  let h4 = 0x85ebca6b ^ input.length;
  for (let i = 0; i < input.length; i++) {
    const ch = input.charCodeAt(i);
    h1 = Math.imul(h1 ^ ch, 2654435761);
    h2 = Math.imul(h2 ^ ch, 1597334677);
    h3 = Math.imul(h3 ^ (ch + i), 2246822519);
    h4 = Math.imul(h4 ^ (ch ^ (i << 3)), 3266489917);
  }
  const f = (x: number): string => {
    let v = Math.imul(x ^ (x >>> 16), 2246822507);
    v = Math.imul(v ^ (v >>> 13), 3266489909);
    return ((v ^ (v >>> 16)) >>> 0).toString(16).padStart(8, '0');
  };
  return `${f(h1)}${f(h2)}${f(h3)}${f(h4)}`;
}

// ---------------------------------------------------------------------------
// OT-33.18: Allow a reviewer to approve individual proposed instruction edits
// ---------------------------------------------------------------------------

export interface InstructionHunk {
  id: string;
  index: number;
  before_start_line: number;
  before_end_line: number;
  after_start_line: number;
  after_end_line: number;
  before_lines: string[];
  after_lines: string[];
  summary: string;
}

export interface HunkReviewPlan {
  edit_id: string;
  target_ref: string;
  before_sha256: string;
  after_sha256: string;
  plan_sha256?: string;
  hunks: InstructionHunk[];
}

/** True ONLY when an authoritative server hunk plan with a non-empty signed
 *  `plan_sha256` has loaded (OT-33.18). */
export function canApproveHunkPlan(plan: HunkReviewPlan | null | undefined): boolean {
  return Boolean(plan?.plan_sha256 && plan.plan_sha256.trim().length > 0);
}

/** Load an authoritative server hunk plan without falling back to unsigned
 *  client diff computation (OT-33.18). */
export async function loadAuthoritativeHunkPlan(
  fetchPlan: () => Promise<HunkReviewPlan>,
): Promise<{ plan: HunkReviewPlan | null; error: string | null }> {
  try {
    const plan = await fetchPlan();
    if (!canApproveHunkPlan(plan)) {
      return { plan: null, error: 'Server returned an unsigned hunk plan.' };
    }
    return { plan, error: null };
  } catch (err) {
    const msg = loadErrorText(err);
    return { plan: null, error: msg || 'Failed to load authoritative hunk plan.' };
  }
}

export interface PartialApprovalResult {
  edit_id: string;
  target_ref: string;
  approved_hunk_ids: string[];
  skipped_hunk_ids: string[];
  merged_content: string;
  merged_sha256: string;
}

type DiffOp = { k: 'keep'; a: number; b: number } | { k: 'del'; a: number } | { k: 'ins'; b: number };

function computeLineOps(before: string[], after: string[]): DiffOp[] {
  const n = before.length;
  const m = after.length;
  let pre = 0;
  while (pre < n && pre < m && before[pre] === after[pre]) pre++;
  let suf = 0;
  while (suf < n - pre && suf < m - pre && before[n - 1 - suf] === after[m - 1 - suf]) suf++;
  const ops: DiffOp[] = [];
  for (let k = 0; k < pre; k++) ops.push({ k: 'keep', a: k, b: k });
  const an = n - pre - suf;
  const bm = m - pre - suf;
  const lcs: number[][] = Array.from({ length: an + 1 }, () => Array(bm + 1).fill(0));
  for (let i = an - 1; i >= 0; i--) {
    for (let j = bm - 1; j >= 0; j--) {
      lcs[i][j] = before[pre + i] === after[pre + j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
    }
  }
  let i = 0;
  let j = 0;
  while (i < an && j < bm) {
    if (before[pre + i] === after[pre + j]) {
      ops.push({ k: 'keep', a: pre + i, b: pre + j });
      i++;
      j++;
    } else if (lcs[i + 1][j] >= lcs[i][j + 1]) {
      ops.push({ k: 'del', a: pre + i });
      i++;
    } else {
      ops.push({ k: 'ins', b: pre + j });
      j++;
    }
  }
  while (i < an) ops.push({ k: 'del', a: pre + i++ });
  while (j < bm) ops.push({ k: 'ins', b: pre + j++ });
  for (let k = 0; k < suf; k++) ops.push({ k: 'keep', a: n - suf + k, b: m - suf + k });
  return ops;
}

export function splitInstructionHunks(
  editId: string,
  targetRef: string,
  before: string,
  after: string,
): HunkReviewPlan {
  const a = before.split('\n');
  const b = after.split('\n');
  const ops = computeLineOps(a, b);
  const hunks: InstructionHunk[] = [];
  let i = 0;
  while (i < ops.length) {
    if (ops[i].k === 'keep') {
      i++;
      continue;
    }
    const beforeLines: string[] = [];
    const afterLines: string[] = [];
    let bMin = 0;
    let bMax = 0;
    let aMin = 0;
    let aMax = 0;
    while (i < ops.length && ops[i].k !== 'keep') {
      const op = ops[i];
      if (op.k === 'del') {
        if (!bMin) bMin = op.a + 1;
        bMax = op.a + 1;
        beforeLines.push(a[op.a]);
      } else if (op.k === 'ins') {
        if (!aMin) aMin = op.b + 1;
        aMax = op.b + 1;
        afterLines.push(b[op.b]);
      }
      i++;
    }
    const firstAdd = afterLines.find((l) => l.trim());
    const firstDel = beforeLines.find((l) => l.trim());
    const summary = firstAdd
      ? `${beforeLines.length === 0 ? 'Add' : 'Update'}: ${firstAdd.trim().slice(0, 72)}`
      : firstDel
        ? `Remove: ${firstDel.trim().slice(0, 72)}`
        : 'Whitespace edit';
    const idx = hunks.length;
    hunks.push({
      id: `hunk-${idx + 1}`,
      index: idx,
      before_start_line: bMin,
      before_end_line: bMax,
      after_start_line: aMin,
      after_end_line: aMax,
      before_lines: beforeLines,
      after_lines: afterLines,
      summary,
    });
  }
  return {
    edit_id: editId,
    target_ref: targetRef,
    before_sha256: fingerprintHex(before),
    after_sha256: fingerprintHex(after),
    hunks,
  };
}

export function applySelectedHunks(
  editId: string,
  targetRef: string,
  before: string,
  after: string,
  approvedHunkIds: string[],
): PartialApprovalResult {
  const a = before.split('\n');
  const b = after.split('\n');
  const ops = computeLineOps(a, b);
  const approved = new Set(approvedHunkIds);
  const out: string[] = [];
  const appliedIds: string[] = [];
  const skippedIds: string[] = [];
  let hunkNum = 0;
  let i = 0;
  while (i < ops.length) {
    const op = ops[i];
    if (op.k === 'keep') {
      out.push(a[op.a]);
      i++;
    } else {
      hunkNum++;
      const id = `hunk-${hunkNum}`;
      const dels: string[] = [];
      const ins: string[] = [];
      while (i < ops.length && ops[i].k !== 'keep') {
        const cur = ops[i];
        if (cur.k === 'del') dels.push(a[cur.a]);
        else if (cur.k === 'ins') ins.push(b[cur.b]);
        i++;
      }
      if (approved.has(id)) {
        appliedIds.push(id);
        out.push(...ins);
      } else {
        skippedIds.push(id);
        out.push(...dels);
      }
    }
  }
  const merged = out.join('\n');
  return {
    edit_id: editId,
    target_ref: targetRef,
    approved_hunk_ids: appliedIds,
    skipped_hunk_ids: skippedIds,
    merged_content: merged,
    merged_sha256: fingerprintHex(merged),
  };
}

// ---------------------------------------------------------------------------
// OT-33.19: Track rejected self-improvement suggestions to avoid repetition
// ---------------------------------------------------------------------------

export interface RejectedSuggestionEntry {
  fingerprint: string;
  target_ref: string;
  kind: string;
  rationale_summary: string;
  edit_id: string;
  rejected_by: string;
  rejected_at: string;
}

export interface ProposedSuggestion {
  id: string;
  target_ref: string;
  kind: string;
  before: string;
  after: string;
  rationale: string;
}

export function suggestionFingerprint(targetRef: string, kind: string, before: string, after: string): string {
  const a = before.split('\n');
  const b = after.split('\n');
  const ops = computeLineOps(a, b);
  const norm = (line: string): string => line.trim().replace(/\s+/g, ' ').toLowerCase();
  let canonical = `${targetRef.trim().toLowerCase()}|${kind.trim().toLowerCase()}|`;
  let changed = false;
  for (const op of ops) {
    if (op.k === 'del') {
      const s = norm(a[op.a]);
      if (s) {
        changed = true;
        canonical += `-${s}\n`;
      }
    } else if (op.k === 'ins') {
      const s = norm(b[op.b]);
      if (s) {
        changed = true;
        canonical += `+${s}\n`;
      }
    }
  }
  if (!changed) canonical += norm(after);
  return fingerprintHex(canonical);
}

export function filterRejectedSuggestions(
  proposals: ProposedSuggestion[],
  rejectedEntries: RejectedSuggestionEntry[],
): { kept: ProposedSuggestion[]; suppressed: { proposal: ProposedSuggestion; matched_fingerprint: string }[] } {
  const rejectedSet = new Set(rejectedEntries.map((e) => e.fingerprint));
  const kept: ProposedSuggestion[] = [];
  const suppressed: { proposal: ProposedSuggestion; matched_fingerprint: string }[] = [];
  for (const p of proposals) {
    const fp = suggestionFingerprint(p.target_ref, p.kind, p.before, p.after);
    if (rejectedSet.has(fp)) suppressed.push({ proposal: p, matched_fingerprint: fp });
    else kept.push(p);
  }
  return { kept, suppressed };
}

// ---------------------------------------------------------------------------
// OT-33.20: Show which sessions motivated a proposed memory rewrite
// ---------------------------------------------------------------------------

export interface SessionRecordRef {
  id?: string;
  kind?: 'session' | 'thread';
  /** Wire fields returned by `/improvement/edits/{eid}/provenance`. */
  source_id?: string;
  source_kind?: string;
  title: string;
  provider: string;
  timestamp: string;
  cwd: string;
  matched?: boolean;
}

export interface MemoryRewriteProvenance {
  edit_id: string;
  target_ref: string;
  target_type?: string;
  revision_id?: string;
  rationale: string;
  motivating_sessions: SessionRecordRef[];
  unresolved_evidence: string[];
}

export interface NormalizedProvenanceItem {
  key: string;
  source_id: string;
  source_kind: string;
  label: string;
  title: string;
  provider: string;
  timestamp: string;
}

export interface NormalizedProvenanceView {
  items: NormalizedProvenanceItem[];
  unresolved: string[];
}

/** Consume server-serialized provenance (`source_id`/`source_kind`, with legacy fallback)
 *  and produce uniquely keyed items (`${source_kind}:${source_id}`) plus unresolved refs (OT-33.20). */
export function normalizeProvenanceResponse(prov: MemoryRewriteProvenance): NormalizedProvenanceView {
  const seen = new Set<string>();
  const items: NormalizedProvenanceItem[] = [];
  for (const ms of prov.motivating_sessions ?? []) {
    const sourceId = (ms.source_id ?? ms.id ?? '').trim();
    const sourceKind = (ms.source_kind ?? ms.kind ?? 'reference').trim() || 'reference';
    if (!sourceId) continue;
    const key = `${sourceKind}:${sourceId}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const title = (ms.title ?? '').trim();
    items.push({
      key,
      source_id: sourceId,
      source_kind: sourceKind,
      label: `${sourceKind}: ${title || sourceId}`,
      title,
      provider: ms.provider ?? '',
      timestamp: ms.timestamp ?? '',
    });
  }
  const unresolved = [...new Set((prov.unresolved_evidence ?? []).map((u) => u.trim()).filter(Boolean))];
  return { items, unresolved };
}

export type { ThreadOptInEntry } from '../../lib/api/types/context-actions';

export function resolveMemoryRewriteProvenance(
  editId: string,
  targetRef: string,
  revisionId: string,
  rationale: string,
  evidenceIds: string[],
  knownSources: SessionRecordRef[],
): MemoryRewriteProvenance {
  const byId = new Map<string, SessionRecordRef>();
  for (const src of knownSources) {
    const sid = src.source_id ?? src.id;
    if (sid) byId.set(sid, src);
  }
  const motivating: SessionRecordRef[] = [];
  const unresolved: string[] = [];
  const seen = new Set<string>();
  for (const raw of evidenceIds) {
    const trimmed = raw.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    const bare = trimmed.replace(/^(?:session|thread):/, '');
    const match = byId.get(trimmed) ?? byId.get(bare);
    if (match) motivating.push(match);
    else unresolved.push(trimmed);
  }
  return {
    edit_id: editId,
    target_ref: targetRef,
    revision_id: revisionId,
    rationale,
    motivating_sessions: motivating,
    unresolved_evidence: unresolved,
  };
}

// ---------------------------------------------------------------------------
// OT-33.21: Exclude selected private projects from improvement sampling
// ---------------------------------------------------------------------------

export interface ImprovementPrivacyConfig {
  private_project: boolean;
  excluded_projects: string[];
}

export function isProjectExcluded(
  privacy: ImprovementPrivacyConfig,
  workspaceId: string,
  workspaceName: string,
  projectPath: string,
): boolean {
  if (privacy.private_project) return true;
  const normPath = projectPath.trim().replace(/\/+$/, '');
  const normWs = workspaceName.trim().toLowerCase();
  const leaf = normPath.split('/').pop()?.toLowerCase() ?? '';
  for (const raw of privacy.excluded_projects) {
    const pat = raw.trim().replace(/\/+$/, '');
    if (!pat) continue;
    if (pat === workspaceId || pat.toLowerCase() === normWs) return true;
    if (normPath && (normPath === pat || normPath.startsWith(`${pat}/`))) return true;
    if (!pat.includes('/') && leaf && leaf === pat.toLowerCase()) return true;
  }
  return false;
}
