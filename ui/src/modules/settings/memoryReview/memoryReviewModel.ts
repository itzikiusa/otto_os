import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import { getDateTimeFormat } from '../../../lib/intlCache.ts';
// Reviewable engineering memory (backlog X7/X8). Pure rules over the existing
// workspace memory API: which kinds of remembered material exist and who can
// read each, how a suggestion is previewed before anything is stored, and what
// the inspector shows about provenance, use, conflicts and references.
import type { Memory, NewMemory } from '../../../lib/api/types/memory';

export type CategoryId = 'preference' | 'decision' | 'convention' | 'persona' | 'vault';
export interface Category {
  id: CategoryId;
  label: string;
  /** Who can read it, in plain words. */
  readers: string;
  /** Where it lives. Only the first three are workspace memories this page stores. */
  storedHere: boolean;
  visibility?: 'private' | 'shared';
  where: string;
}

export const CATEGORIES: Category[] = [
  { id: 'preference', label: 'Personal preference', readers: 'Only you (an Otto administrator can manage it)', storedHere: true, visibility: 'private', where: 'Workspace memory, private' },
  { id: 'decision', label: 'Workspace decision', readers: 'Everyone in this workspace', storedHere: true, visibility: 'shared', where: 'Workspace memory, shared' },
  { id: 'convention', label: 'Project convention', readers: 'Everyone in this workspace', storedHere: true, visibility: 'shared', where: 'Workspace memory, shared' },
  { id: 'persona', label: 'Persona note', readers: 'The personal agent’s owner', storedHere: false, where: 'Personal Agents ▸ the agent ▸ Memory — not stored here' },
  { id: 'vault', label: 'Vault content', readers: 'Anyone who can open the vault folder', storedHere: false, where: 'Vault notes (files) — not stored here' },
];
export const STORABLE = CATEGORIES.filter((c) => c.storedHere);
export const categoryOf = (id: string): Category | undefined => CATEGORIES.find((c) => c.id === id);

/** The category an existing memory reads as. */
export function categoryOfMemory(m: Pick<Memory, 'kind' | 'visibility'>): Category {
  if (m.visibility === 'private') return CATEGORIES[0];
  return categoryOf(m.kind) ?? CATEGORIES[1];
}

export interface Suggestion {
  title: string;
  body: string;
  /** Why it matters — kept with the memory as a tag-free body line. */
  why: string;
  /** Where it came from: a session, review, PR, file… (free text, required). */
  source: string;
  category: CategoryId;
}

export function suggestionProblems(s: Suggestion): string[] {
  const out: string[] = [];
  if (!s.title.trim()) out.push('Give it a short title');
  if (!s.body.trim()) out.push('Write what should be remembered');
  if (!s.source.trim()) out.push('Say where this came from');
  if (!categoryOf(s.category)?.storedHere) out.push('This kind is not stored in workspace memory');
  if (s.body.length > 4000) out.push('Keep it under 4,000 characters');
  return out;
}

/** The exact request an approval sends — one POST, the chosen scope only. */
export function newMemoryOf(s: Suggestion): NewMemory {
  const c = categoryOf(s.category)!;
  const body = s.why.trim() ? s.body.trim() + '\n\nWhy it matters: ' + s.why.trim() : s.body.trim();
  return {
    scope: 'workspace', kind: c.id, title: s.title.trim().slice(0, 200), body,
    source_kind: 'manual', source_ref: s.source.trim().slice(0, 500), visibility: c.visibility,
  };
}

/** The preview lines shown before approval. */
export function previewOf(s: Suggestion, workspaceName: string): string[] {
  const c = categoryOf(s.category);
  if (!c) return [];
  return [
    'Kind: ' + c.label,
    'Stored in: ' + c.where + ' of “' + workspaceName + '” only — other workspaces never see it',
    'Readable by: ' + c.readers,
    'From: ' + (s.source.trim() || '(missing)'),
    'Used: when agent sessions in this workspace search or recall memory',
  ];
}

/** Provenance in words (merge/split/import records carry op + source ids). */
export function provenanceOf(m: Pick<Memory, 'provenance_json' | 'source_kind' | 'source_ref' | 'created_at'>): string {
  let op = '';
  try {
    const p = m.provenance_json ? safeJsonParseObject<Record<string, unknown>>(m.provenance_json, {}) : null;
    if (p && typeof p === 'object' && typeof p.op === 'string') {
      const n = Array.isArray(p.sources) ? p.sources.length : Array.isArray(p.source_ids) ? p.source_ids.length : 0;
      op = p.op + (n ? ' of ' + n + (n === 1 ? ' memory' : ' memories') : '');
    }
  } catch { /* unreadable provenance stays unnamed */ }
  const src = m.source_kind + (m.source_ref ? ' · ' + m.source_ref : '');
  return [op, src].filter(Boolean).join(' · ');
}

const MEM_FULL_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
const MEM_DATE_FMT = getDateTimeFormat();
const fmtMemFull = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : MEM_FULL_FMT.format(d); };
const fmtMemDate = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : MEM_DATE_FMT.format(d); };

/** Where it was applied, from the use counters the store keeps. */
export function appliedOf(m: Pick<Memory, 'access_count' | 'last_accessed_at'>): string {
  if (!m.access_count) return 'Not used by any session yet';
  return 'Used ' + m.access_count + (m.access_count === 1 ? ' time' : ' times') + (m.last_accessed_at ? ', last ' + fmtMemFull(m.last_accessed_at) : '');
}

/** How a conflict was resolved, from lifecycle state and supersession. */
export function conflictOf(m: Pick<Memory, 'state' | 'superseded_by' | 'active'>): string | null {
  if (m.superseded_by) return 'Replaced by a newer memory — sessions use that one instead';
  if (m.state === 'contradicted') return 'Marked contradicted — sessions are told it conflicts with newer material';
  if (m.state === 'stale') return 'Marked stale — kept for reference, ranked below current memory';
  if (m.state === 'suggested') return 'Suggested — not confirmed by a person yet';
  return null;
}

/** References without a link are shown as unavailable so the person can fix or forget. */
export const unavailableRefs = (m: Pick<Memory, 'refs'>) => m.refs.filter((r) => !r.url && !r.ref.trim());
export const expiryOf = (m: Pick<Memory, 'expires_at'>, now = Date.now()) =>
  !m.expires_at ? 'No expiry' : Date.parse(m.expires_at) <= now ? 'Expired ' + fmtMemDate(m.expires_at) : 'Expires ' + fmtMemDate(m.expires_at);

/** A forgotten id never counts as present in fresh results. */
export const stillPresent = (ids: string[], forgotten: Set<string>) => ids.filter((id) => forgotten.has(id));
