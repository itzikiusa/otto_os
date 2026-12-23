// Which saved version a request tab came from (pure). A tab remembers it as
// `ApiDraft.base`, so "edited" means "differs from what it was loaded from",
// also after a reload and when the request was saved elsewhere since. The base
// is fingerprints, not a second copy of the request: they are taken from saved
// rows only (never from typed text) and a body may be large.

import type { ApiAuth, ApiKeyVal, ApiRequest, UpsertApiRequestReq } from '../../api/types';
import { draftToExtras, extrasToDraft, type ApiDraft, type SavedBase } from './model';
import { refillCredentials, stillLost } from '../../api/apiSecretShapes';
import { routeKey } from '../../api/k8sRoute';
import { newId } from '../../id';

/** Reason marker for clean saved requests whose >200 KB body was omitted from
 *  localStorage and should be reloaded automatically from the daemon (UX #75). */
export const RESTORE_SAVED_BODY_REASON = 'Restoring large request body from saved request…';

/** A saved request as a builder draft (persisted extras included). */
export function rowDraft(r: ApiRequest): ApiDraft {
  return extrasToDraft(
    {
      tabId: newId(),
      requestId: r.id,
      base: savedBase(r),
      name: r.name,
      kind: 'http',
      method: r.method,
      url: r.url,
      headers: r.headers.map((h) => ({ ...h })),
      query: r.query.map((q) => ({ ...q })),
      body_mode: r.body_mode,
      body: r.body,
      auth: { ...r.auth },
      ssh_connection_id: r.ssh_connection_id ?? null,
      k8s_route: r.k8s_route ?? null,
      proto: '',
      grpc_method: '',
    },
    r.extras,
  );
}

/** A saved request as the PATCH that leaves it unchanged. `auth` is omitted: the
 *  daemon then keeps the stored credentials and their host bindings. */
export function rowUpsert(r: ApiRequest): UpsertApiRequestReq {
  return {
    collection_id: r.collection_id ?? null,
    name: r.name,
    method: r.method,
    url: r.url,
    headers: r.headers,
    query: r.query,
    body_mode: r.body_mode,
    body: r.body,
    ssh_connection_id: r.ssh_connection_id ?? null,
    k8s_route: r.k8s_route ?? null,
    extras: r.extras ?? undefined,
  };
}

/** `a` was saved after `b`. (Without the Z, which sorts after a digit, the
 *  daemon's timestamps order as strings, to the microsecond.) */
export function isNewer(a: ApiRequest, b: ApiRequest): boolean {
  return a.updated_at.replace('Z', '') > b.updated_at.replace('Z', '');
}

/** 53-bit string hash (cyrb53): tells versions apart, protects nothing. */
function hash(s: string): string {
  let a = 0xdeadbeef, b = 0x41c6ce57;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    a = Math.imul(a ^ c, 2654435761);
    b = Math.imul(b ^ c, 1597334677);
  }
  a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909);
  b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909);
  return (4294967296 * (2097151 & b) + (a >>> 0)).toString(36);
}

/** Auth with its members in one order: the daemon's and the builder's differ.
 *  `saved` is the daemon's mark beside a saved login, never an edit. */
export function authKey(auth: ApiAuth): string {
  return JSON.stringify(Object.entries(auth).filter(([k]) => k !== 'saved').sort(([a], [b]) => (a < b ? -1 : 1)));
}
/** Rows as they count for the dirty check: blank ones don't. */
const kvKey = (rows: ApiKeyVal[]) => rows
  .filter((r) => r.key.trim() !== '' || r.value.trim() !== '')
  .map((r) => [r.key, r.value, r.enabled ?? true]);
/** Everything a save writes except the name, the place, the auth and the body.
 *  A route is added only when there is one: tabs stored before routes existed
 *  keep their fingerprint. */
function restKey(d: Omit<ApiDraft, 'base'>): string {
  return hash(JSON.stringify([d.method, d.url, d.body_mode, d.ssh_connection_id ?? null, kvKey(d.headers), kvKey(d.query), draftToExtras(d),
    ...(d.k8s_route ? [routeKey(d.k8s_route)] : [])]));
}

/** What a tab showing exactly this saved version remembers of it. */
export function savedBase(r: ApiRequest): SavedBase {
  const { headers, query, method, url, body_mode, body, auth, name } = r;
  const d = extrasToDraft({ requestId: r.id, kind: 'http', headers, query, method, url, body_mode, body, auth, name,
    ssh_connection_id: r.ssh_connection_id ?? null, k8s_route: r.k8s_route ?? null, proto: '', grpc_method: '' }, r.extras);
  return { version: r.updated_at, name, auth: hash(authKey(auth)), body: hash(body), bodyLength: body.length, rest: restKey(d) };
}

/** The tab's saved body was too large to store and has not been put back yet. */
const bodyPending = (d: ApiDraft) => d.body === '' && d.historyReplay?.reason === RESTORE_SAVED_BODY_REASON;
/** The tab's body is still the one it was loaded with. */
export function bodyUntouched(d: ApiDraft, base: SavedBase): boolean {
  return bodyPending(d) || (d.body.length === base.bodyLength && hash(d.body) === base.body);
}
/** Anything but the name was edited since `base`. */
export function contentEdited(d: ApiDraft, base: SavedBase): boolean {
  return restKey(d) !== base.rest || hash(authKey(d.auth)) !== base.auth || !bodyUntouched(d, base);
}
const nameEdited = (d: ApiDraft, base: SavedBase) => d.name.trim() !== '' && d.name !== base.name;
export function editedSince(d: ApiDraft, base: SavedBase): boolean {
  return nameEdited(d, base) || contentEdited(d, base);
}
/** `base` for an untouched tab stored without its credentials: such a tab still
 *  counts as untouched when it is restored. */
export function baseWithout(stored: ApiDraft, base: SavedBase): SavedBase {
  return { ...base, rest: restKey(stored), auth: hash(authKey(stored.auth)) };
}
/** Two versions that differ in name or place at most. */
export function sameContent(a: SavedBase, b: SavedBase): boolean {
  return a.rest === b.rest && a.auth === b.auth && a.body === b.body && a.bodyLength === b.bodyLength;
}

/** `tab` once the saved request reads `row`. Untouched, it shows `row`. Edited,
 *  it keeps every edit; its base moves on only when the newer version clashes
 *  with none of them (a rename or move elsewhere, or the same edit). A tab from
 *  a release that remembered no version counts as edited when it differs.
 *  Returns `tab` itself when nothing changes. */
export function followRow(tab: ApiDraft, row: ApiRequest, next: SavedBase = savedBase(row)): ApiDraft {
  const base = tab.base;
  const sameVersion = base?.version === next.version;
  let kept = bodyPending(tab) ? { ...tab, body: row.body, historyReplay: undefined } : tab;
  if (tab.lostCredentials && base && (sameVersion || sameContent(base, next))) {
    const filled = refillCredentials(kept, tab.lostCredentials, row);
    // Typed here and never saved: that version doesn't hold them either.
    const missing = stillLost(filled, tab.lostCredentials);
    if (missing.length < stillLost(kept, tab.lostCredentials).length) {
      kept = { ...filled, lostCredentials: missing.length ? missing : undefined };
    }
  }
  if (sameVersion) return kept === tab ? tab : { ...kept, base: next };
  if (base && !editedSince(tab, base)) return { ...rowDraft(row), tabId: tab.tabId };
  if (!editedSince(kept, next)) return { ...kept, base: next, name: row.name };
  if (!base || !sameContent(base, next)) return kept;
  if (!nameEdited(tab, base)) return { ...kept, base: next, name: row.name };
  return row.name === base.name ? { ...kept, base: next } : kept;
}
