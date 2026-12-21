import { safeJsonParse } from '../safeJson.ts';

// Phone pairing — the pure parts (plain-Node importable for unit tests).
//
// A "Pair phone" QR encodes `<served url>/#/pair/<code>[/<next…>]`. The router
// captures the one-time code from the fragment, strips it from the visible URL
// and history (like a share token), and keeps it — plus the validated `next`
// route the phone lands on after approval — in tab-scoped sessionStorage so a
// reload of the pairing page still works. The code is single-use and expires
// in two minutes server-side; nothing here is a long-lived secret.

/** Session/thread ids the `next` allow-list accepts (ULIDs, uuids, slugs). */
const ID = /^[A-Za-z0-9_-]{1,64}$/;
const SAFE_IDENT = /^[A-Za-z0-9_.:-]{1,128}$/;

export type HandoffEntityKind = 'session' | 'thread' | 'approval';

/** Exact 5-tuple binding a desktop↔phone handoff to one task/turn on one Mac (OT-36.01). */
export interface HandoffBinding {
  machineId: string;
  workspaceId: string;
  entityKind: HandoffEntityKind;
  entityId: string;
  revision: string;
  handoffId?: string;
}

function validIdent(raw: unknown, maxLen = 128): raw is string {
  return typeof raw === 'string' && raw.length > 0 && raw.length <= maxLen && SAFE_IDENT.test(raw) && !raw.includes('..');
}

/** Validate and normalize a 5-tuple handoff binding (`null` on any malformed field). */
export function validateHandoffBinding(raw: unknown): HandoffBinding | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const r = raw as Record<string, unknown>;
  const machineId = typeof r.machineId === 'string' ? r.machineId.trim() : '';
  const workspaceId = typeof r.workspaceId === 'string' ? r.workspaceId.trim() : '';
  const entityKind = r.entityKind;
  const entityId = typeof r.entityId === 'string' ? r.entityId.trim() : '';
  const revision = typeof r.revision === 'string' ? r.revision.trim() : '';
  const handoffId = typeof r.handoffId === 'string' ? r.handoffId.trim() : undefined;
  if (!validIdent(machineId, 128) || !validIdent(workspaceId, 64)) return null;
  if (entityKind !== 'session' && entityKind !== 'thread' && entityKind !== 'approval') return null;
  if (!ID.test(entityId) || !validIdent(revision, 128)) return null;
  if (handoffId !== undefined && handoffId !== '' && !ID.test(handoffId)) return null;
  return {
    machineId,
    workspaceId,
    entityKind,
    entityId,
    revision,
    ...(handoffId ? { handoffId } : {}),
  };
}

/** Canonical allow-listed route (`agents/<id>` or `threads/<id>`) for a handoff binding. */
export function handoffRouteOf(binding: HandoffBinding): string | null {
  const valid = validateHandoffBinding(binding);
  if (!valid) return null;
  const route = valid.entityKind === 'session' ? `agents/${valid.entityId}` : `threads/${valid.entityId}`;
  return validNext(route);
}

/** Parse and verify a handoff binding from a `#/<route>?m=...&w=...&k=...&e=...&r=...` fragment or URL. */
export function parseHandoffFromFragment(raw: string | null | undefined): { route: string; binding: HandoffBinding } | null {
  if (!raw) return null;
  const hashIdx = raw.indexOf('#');
  const frag = (hashIdx >= 0 ? raw.slice(hashIdx + 1) : raw).replace(/^\/+/, '');
  const qIdx = frag.indexOf('?');
  if (qIdx < 0) return null;
  const routePart = frag.slice(0, qIdx);
  const queryPart = frag.slice(qIdx + 1);
  const route = validNext(routePart);
  if (!route) return null;
  const params = new URLSearchParams(queryPart);
  const binding = validateHandoffBinding({
    machineId: params.get('m') ?? undefined,
    workspaceId: params.get('w') ?? undefined,
    entityKind: params.get('k') ?? undefined,
    entityId: params.get('e') ?? undefined,
    revision: params.get('r') ?? undefined,
    handoffId: params.get('h') ?? undefined,
  });
  if (!binding) return null;
  const expectedRoute = handoffRouteOf(binding);
  if (!expectedRoute || expectedRoute !== route) return null;
  return { route, binding };
}

/** Parse `#/pair/<code>[/<next…>[?m=...]]` keeping both `next` and any validated handoff binding. */
export function parsePairHandoff(parts: readonly string[]): { code: string; next: string | null; handoff: HandoffBinding | null } | null {
  if (parts[0] !== 'pair' || parts.length < 2) return null;
  const code = parts[1];
  if (!validPairCode(code)) return null;
  const rawRest = parts.slice(2).join('/');
  if (!rawRest) return { code, next: null, handoff: null };
  const qIdx = rawRest.indexOf('?');
  if (qIdx < 0) {
    return { code, next: validNext(rawRest), handoff: null };
  }
  const parsed = parseHandoffFromFragment(rawRest);
  if (parsed) {
    return { code, next: parsed.route, handoff: parsed.binding };
  }
  return { code, next: validNext(rawRest.slice(0, qIdx)), handoff: null };
}

/**
 * The in-app routes a pairing may land on — mirrors the daemon's allow-list
 * exactly: `''`, `home`, `agents`, `threads`, `agents/<id>`, `threads/<id>`.
 * Anything else (another module, a share route, an external URL, `..`) is
 * dropped to `null` so a crafted QR can't steer the new device anywhere else.
 */
export function validNext(raw: string | null | undefined): string | null {
  if (raw == null) return null;
  const r = raw.replace(/^#?\/?/, '');
  if (r === '' || r === 'home' || r === 'agents' || r === 'threads') return r;
  const m = /^(agents|threads)\/(.+)$/.exec(r);
  if (m && ID.test(m[2])) return r;
  return null;
}

/** A one-time pairing code: URL-safe, long (≥32 random bytes encoded). */
export function validPairCode(raw: string | null | undefined): boolean {
  return !!raw && /^[A-Za-z0-9_-]{32,128}$/.test(raw);
}

// ---- tab-scoped pairing state -------------------------------------------

export type PairStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

const KEY = 'otto_pair';

/** What the phone remembers while it pairs (tab-scoped). */
export interface PairState {
  code: string | null;
  next: string | null;
  /** Set once claimed: the handle the phone polls with. */
  pairingId?: string;
  pollSecret?: string;
  confirmCode?: string;
  expiresAt?: string;
  /** Exact task coordinates carried from "Continue on phone" (OT-36.01). */
  handoff?: HandoffBinding;
}

function store(s?: PairStorage | null): PairStorage | null {
  if (s !== undefined) return s;
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

let memory: PairState | null = null;

export function savePairState(state: PairState | null, s?: PairStorage | null): void {
  memory = state;
  try {
    const st = store(s);
    if (!st) return;
    if (state) st.setItem(KEY, JSON.stringify(state));
    else st.removeItem(KEY);
  } catch {
    /* storage disabled: memory still carries this load */
  }
}

export function loadPairState(s?: PairStorage | null): PairState | null {
  if (memory) return memory;
  try {
    const raw = store(s)?.getItem(KEY);
    if (!raw) return null;
    const v = safeJsonParse<Partial<PairState> | null>(raw, null);
    if (!v || typeof v !== 'object' || Array.isArray(v)) return null;
    const handoff = validateHandoffBinding(v.handoff);
    return {
      code: typeof v.code === 'string' && validPairCode(v.code) ? v.code : null,
      next: validNext(typeof v.next === 'string' ? v.next : null),
      pairingId: typeof v.pairingId === 'string' ? v.pairingId : undefined,
      pollSecret: typeof v.pollSecret === 'string' ? v.pollSecret : undefined,
      confirmCode: typeof v.confirmCode === 'string' ? v.confirmCode : undefined,
      expiresAt: typeof v.expiresAt === 'string' ? v.expiresAt : undefined,
      ...(handoff ? { handoff } : {}),
    };
  } catch {
    return null;
  }
}

/** Test seam: forget the in-memory copy. */
export function resetPairMemory(): void {
  memory = null;
}
