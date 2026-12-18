// Saved investigations (backlog X5) and their handoff (X6). Pure and local:
// an investigation lives on this device for one person in one workspace, and
// holds only what the person explicitly added. Three kinds of material stay
// distinguishable everywhere:
//  - observations — an excerpt frozen when it was captured (never edited);
//  - live links — a pointer into Otto whose data may have changed since;
//  - hypotheses — editable, attributed to you or to a named agent.
// A handoff is composed from the investigation, filtered for its audience,
// and only ever copied by the person: nothing here sends anything.
import { safeJsonParseArray } from '../../../lib/safeJson.ts';
import { connectionOf, joinReport, scopeLine, scopeOf, type Connection, type Scope } from './scope.ts';

export const ENVIRONMENTS = ['dev', 'staging', 'prod'] as const;
export type Env = (typeof ENVIRONMENTS)[number];
export const EVIDENCE_KINDS = ['ci', 'log', 'terminal', 'api', 'k8s', 'cloud', 'container'] as const;
export type EvidenceKind = (typeof EVIDENCE_KINDS)[number];
export const RELATED_KINDS = ['deployment', 'commit', 'issue', 'incident'] as const;
export type RelatedKind = (typeof RELATED_KINDS)[number];

export type Evidence = {
  id: string;
  kind: EvidenceKind;
  mode: 'observation' | 'live';
  /** Where it came from, as the person named it (e.g. "Kitchen CI · Menu #5"). */
  source: string;
  environment: Env;
  /** Source timestamp (ISO). */
  observedAt: string;
  capturedAt: number;
  /** Frozen text (observations only). */
  excerpt?: string;
  /** An Otto route (live links only), e.g. "ci". */
  route?: string;
  /** Kept from restricted observers and external audiences. */
  restricted: boolean;
  /** Runtime cues it came with (E4). */
  scope?: Scope;
  /** Set when the pinned connection changed away from the one it came from. */
  staleFrom?: string;
};
export type Related = { id: string; kind: RelatedKind; ref: string; sourceAt: string | null; note: string };
export type Author = { kind: 'person' } | { kind: 'agent'; name: string };
export type Hypothesis = { id: string; text: string; author: Author; status: 'open' | 'supported' | 'rejected' };
export type Investigation = {
  v: 1;
  id: string;
  question: string;
  environment: Env;
  from: string;
  to: string;
  createdAt: number;
  updatedAt: number;
  evidence: Evidence[];
  related: Related[];
  hypotheses: Hypothesis[];
  questions: string[];
  /** The one connection the investigation is pinned to (E4). */
  connection?: Connection;
};

export const LIMITS = { investigations: 50, evidence: 60, excerpt: 4000, text: 600, items: 40 };
const ID = /^[\w-]{1,64}$/;
const ROUTE = /^[a-z][a-z0-9-]{0,23}(?:\/[\w.-]{1,160}){0,4}$/;
const str = (v: unknown, max = LIMITS.text): string => (typeof v === 'string' ? v.slice(0, max) : '');
const iso = (v: unknown): string | null => (typeof v === 'string' && v.length <= 40 && !Number.isNaN(Date.parse(v)) ? v : null);
const pos = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v > 0;
const oneOf = <T extends string>(list: readonly T[], v: unknown): v is T => typeof v === 'string' && (list as readonly string[]).includes(v);

export function storeKey(user: string, workspace: string): string {
  return 'otto.investigations.v1.' + JSON.stringify([user, workspace]);
}

export function newInvestigation(id: string, question: string, environment: Env, from: string, to: string, now: number): Investigation {
  return { v: 1, id, question: str(question.trim()), environment, from, to, createdAt: now, updatedAt: now, evidence: [], related: [], hypotheses: [], questions: [] };
}

function evidenceOf(v: unknown): Evidence | null {
  if (!v || typeof v !== 'object') return null;
  const r = v as Record<string, unknown>;
  const observedAt = iso(r.observedAt);
  if (!(typeof r.id === 'string' && ID.test(r.id)) || !oneOf(EVIDENCE_KINDS, r.kind) || !oneOf(ENVIRONMENTS, r.environment) ||
    !observedAt || !pos(r.capturedAt) || !str(r.source).trim()) return null;
  const extra = { ...(scopeOf(r.scope) ? { scope: scopeOf(r.scope)! } : {}), ...(typeof r.staleFrom === 'string' && r.staleFrom.trim() ? { staleFrom: r.staleFrom.slice(0, 120) } : {}) };
  if (r.mode === 'observation') {
    const excerpt = str(r.excerpt, LIMITS.excerpt);
    if (!excerpt.trim()) return null;
    return { id: r.id, kind: r.kind, mode: 'observation', source: str(r.source), environment: r.environment, observedAt, capturedAt: r.capturedAt, excerpt, restricted: r.restricted === true, ...extra };
  }
  if (r.mode === 'live') {
    if (typeof r.route !== 'string' || !ROUTE.test(r.route)) return null;
    return { id: r.id, kind: r.kind, mode: 'live', source: str(r.source), environment: r.environment, observedAt, capturedAt: r.capturedAt, route: r.route, restricted: r.restricted === true, ...extra };
  }
  return null;
}

export function investigationOf(v: unknown): Investigation | null {
  if (!v || typeof v !== 'object') return null;
  const r = v as Record<string, unknown>;
  if (r.v !== 1 || typeof r.id !== 'string' || !ID.test(r.id) || !str(r.question).trim() || !oneOf(ENVIRONMENTS, r.environment) ||
    !iso(r.from) || !iso(r.to) || !pos(r.createdAt) || !pos(r.updatedAt)) return null;
  const list = (x: unknown) => (Array.isArray(x) ? x.slice(0, LIMITS.evidence) : []);
  return {
    v: 1, id: r.id, question: str(r.question), environment: r.environment, from: r.from as string, to: r.to as string,
    createdAt: r.createdAt, updatedAt: r.updatedAt,
    evidence: list(r.evidence).map(evidenceOf).filter((e): e is Evidence => !!e),
    related: list(r.related).flatMap((x) => {
      const o = x as Record<string, unknown>;
      return o && typeof o.id === 'string' && ID.test(o.id) && oneOf(RELATED_KINDS, o.kind)
        ? [{ id: o.id, kind: o.kind, ref: str(o.ref, 200), sourceAt: iso(o.sourceAt), note: str(o.note) }] : [];
    }),
    hypotheses: list(r.hypotheses).flatMap((x) => {
      const o = x as Record<string, unknown>;
      const a = o?.author as Record<string, unknown> | undefined;
      const author: Author | null = a?.kind === 'person' ? { kind: 'person' } : a?.kind === 'agent' && str(a.name, 80).trim() ? { kind: 'agent', name: str(a.name, 80) } : null;
      return o && typeof o.id === 'string' && ID.test(o.id) && str(o.text).trim() && author && oneOf(['open', 'supported', 'rejected'] as const, o.status)
        ? [{ id: o.id, text: str(o.text), author, status: o.status }] : [];
    }),
    questions: list(r.questions).map((q) => str(q)).filter((q) => q.trim()),
    ...(connectionOf(r.connection) && connectionOf(r.connection)!.environment === r.environment ? { connection: connectionOf(r.connection)! } : {}),
  };
}

export function parseStore(raw: string | null): Investigation[] {
  if (!raw) return [];
  const v = safeJsonParseArray<unknown>(raw, []);
  return v.slice(0, LIMITS.investigations).map(investigationOf).filter((x): x is Investigation => !!x);
}

export type EvidenceInput = Omit<Evidence, 'id' | 'capturedAt' | 'staleFrom'>;

/** Add evidence the person selected. Refuses (never re-scopes) evidence from
 *  another environment; reports when it falls outside the time range. */
export function addEvidence(inv: Investigation, input: EvidenceInput, id: string, now: number):
  { ok: true; inv: Investigation; outside: boolean } | { ok: false; error: string } {
  if (input.environment !== inv.environment) {
    return { ok: false, error: 'This evidence is from ' + input.environment + '; the investigation is ' + inv.environment + '. It was not added — start a separate investigation for ' + input.environment + '.' };
  }
  if (inv.evidence.length >= LIMITS.evidence) return { ok: false, error: 'This investigation holds the most evidence it can.' };
  const ev = evidenceOf({ ...input, id, capturedAt: now });
  if (!ev) return { ok: false, error: input.mode === 'observation' ? 'Add the excerpt and its source.' : 'Pick what to link to.' };
  const t = Date.parse(ev.observedAt);
  const outside = t < Date.parse(inv.from) || t > Date.parse(inv.to);
  return { ok: true, inv: { ...inv, evidence: [...inv.evidence, ev], updatedAt: now }, outside };
}

/** A related item without a reference or a source time is a missing link. */
export const missingLink = (r: Related): boolean => !r.ref.trim() || !r.sourceAt;

const MINUTE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/;
/** Range inputs have minute precision: a "To" of 18:00 includes 18:00:59. */
export function outsideRange(inv: Investigation, e: Evidence): boolean {
  const t = Date.parse(e.observedAt);
  return t < Date.parse(inv.from) || t > Date.parse(inv.to) + (MINUTE.test(inv.to) ? 59_999 : 0);
}

// --- Handoff (X6) -----------------------------------------------------------

export type Audience = 'me' | 'workspace' | 'restricted' | 'external';
export const AUDIENCES: readonly { id: Audience; label: string; outward: boolean }[] = [
  { id: 'me', label: 'Only me', outward: false },
  { id: 'workspace', label: 'Workspace members', outward: false },
  { id: 'restricted', label: 'Restricted observer', outward: false },
  { id: 'external', label: 'Outside Otto (ticket or message)', outward: true },
];
export const isOutward = (a: Audience): boolean => AUDIENCES.find((x) => x.id === a)?.outward ?? true;

/** The evidence a given audience may see: what the author kept, minus
 *  restricted material for restricted observers and anyone outside Otto. */
export function permitted(inv: Investigation, excluded: ReadonlySet<string>, audience: Audience): Evidence[] {
  return inv.evidence.filter((e) => !excluded.has(e.id) && !(e.restricted && (audience === 'restricted' || audience === 'external')));
}
export function withheld(inv: Investigation, excluded: ReadonlySet<string>, audience: Audience): Evidence[] {
  const ok = new Set(permitted(inv, excluded, audience).map((e) => e.id));
  return inv.evidence.filter((e) => !ok.has(e.id));
}

export function defaultSummary(inv: Investigation): string {
  const supported = inv.hypotheses.filter((h) => h.status === 'supported');
  return [
    inv.question.trim(),
    'Environment: ' + inv.environment + ' · ' + inv.from + ' → ' + inv.to,
    supported.length ? 'Most likely: ' + supported.map((h) => h.text).join('; ') : 'No hypothesis is supported yet.',
  ].join('\n');
}

const who = (a: Author) => (a.kind === 'agent' ? 'Agent suggestion · ' + a.name + ' (unverified)' : 'You');

/** The exact text the audience gets. Withheld material is counted, never named. */
export function handoffText(inv: Investigation, summary: string, excluded: ReadonlySet<string>, audience: Audience): string {
  const shown = permitted(inv, excluded, audience);
  const hidden = inv.evidence.length - shown.length;
  const lines: string[] = ['# ' + inv.question.trim(), '', summary.trim(), '', '## Evidence'];
  if (!shown.length) lines.push('- (none shared)');
  for (const e of shown) {
    const cue = scopeLine(e.scope) ? ' · ' + scopeLine(e.scope) : '';
    const stale = e.staleFrom ? ' · stale: from previous connection ' + e.staleFrom : '';
    lines.push(e.mode === 'observation'
      ? '- Observation · ' + e.source + ' · observed ' + e.observedAt + cue + stale + ' (frozen)\n  > ' + (e.excerpt ?? '').split('\n').join('\n  > ')
      : '- Live link · ' + e.source + ' · observed ' + e.observedAt + cue + stale + ' (may have changed since)');
  }
  if (hidden) lines.push('- ' + hidden + (hidden === 1 ? ' item' : ' items') + ' withheld from this audience');
  const joins = joinReport({ ...inv, evidence: shown });
  if (inv.connection || joins.length) {
    lines.push('', '## Scope');
    if (inv.connection) lines.push('- Pinned to ' + inv.connection.name + ' (' + inv.connection.environment + ')' + (scopeLine({ ...inv.connection, connection: undefined }) ? ' · ' + scopeLine({ ...inv.connection, connection: undefined }) : ''));
    for (const j of joins) lines.push('- ' + j);
  }
  if (inv.related.length) {
    lines.push('', '## Related');
    for (const r of inv.related) lines.push('- ' + r.kind + ' ' + (r.ref.trim() || '(missing)') + (missingLink(r) ? ' — missing link' : ' · ' + r.sourceAt));
  }
  if (inv.hypotheses.length) {
    lines.push('', '## Hypotheses');
    for (const h of inv.hypotheses) lines.push('- [' + h.status + '] ' + h.text + ' — ' + who(h.author));
  }
  if (inv.questions.length) {
    lines.push('', '## Unanswered questions');
    for (const q of inv.questions) lines.push('- ' + q);
  }
  return lines.join('\n');
}
