// Client-side mirror of the daemon's `api_secrets` shapes (which auth members
// and which header/query rows carry credentials, and the history mask), plus
// the two pure transforms the API-client store needs:
//   • stripSecretsForStorage — what an open tab may write to localStorage;
//   • unmaskHistory — how a masked history snapshot is replayed.
// Pure + framework-free so `unit/apiSecretShapes.test.ts` can exercise it.

import type { ApiAuth, ApiKeyVal } from './types';

/** The masked value the daemon writes into history snapshots. */
export const MASK = '***';

/** Secret members per auth type — mirrors `api_secrets::secret_members`. */
export const SECRET_MEMBERS: Record<string, readonly string[]> = {
  bearer: ['token'],
  basic: ['password'],
  api_key: ['value'],
  oauth2: ['client_secret', 'refresh_token', 'password', 'access_token'],
  jwt: ['signing_key'],
};

/** The header a signed token goes in, for code to paste elsewhere: the token
 *  itself exists only while Otto sends. */
export function signedTokenHeader(a: Extract<ApiAuth, { type: 'jwt' }>): [name: string, value: string] {
  return [a.header.trim() || 'Authorization', [a.prefix.trim(), MASK].filter(Boolean).join(' ')];
}

/** Header/query keys that carry credentials — mirrors
 *  `api_secrets::sensitive_header_key` (name-shaped + well-known headers). */
export function sensitiveKey(key: string): boolean {
  const k = key.toLowerCase();
  return (
    ['token', 'secret', 'passw', 'apikey', 'api_key', 'api-key', 'authorization', 'credential'].some((s) => k.includes(s)) ||
    ['proxy-authorization', 'cookie', 'set-cookie', 'x-api-key', 'x-auth-token'].includes(k)
  );
}

/** A value that references variables (`Bearer {{token}}`) carries no secret itself. */
function isPlaceholder(v: string): boolean {
  return v.includes('{{');
}

/** The request-shaped parts both transforms work on. */
export interface SecretBearing {
  auth: ApiAuth;
  headers: ApiKeyVal[];
  query: ApiKeyVal[];
}

function sameKey(a: string, b: string): boolean {
  return a.toLowerCase() === b.toLowerCase();
}

/** A credential a tab was stored without: which one, never its value. */
export interface LostCredential {
  in: 'auth' | 'headers' | 'query';
  key: string;
}

/** Copy of `d` safe to write to localStorage: every PLAINTEXT secret (auth
 *  secret members, credential-carrying header/query rows) is replaced by the
 *  saved request's stored form (its Keychain marker / its own row value) when
 *  the tab belongs to one, else by ''. Keychain markers and `{{var}}`
 *  references are kept. Secrets typed into a tab therefore never reach disk
 *  outside the Keychain — they just don't survive a relaunch.
 *  `sameVersion` false: `saved` is not the version the tab was loaded from, so
 *  only a value the two share is written. `lost` lists what became ''. */
export function stripSecretsForStorage<T extends SecretBearing>(
  d: T,
  saved?: SecretBearing,
  sameVersion = true,
): T & { lost: LostCredential[] } {
  const lost: LostCredential[] = [];
  const storable = (where: LostCredential['in'], key: string, value: string, stored: unknown): unknown => {
    if (stored !== undefined && stored !== '' && (sameVersion || stored === value)) return stored;
    lost.push({ in: where, key });
    return '';
  };
  const auth = { ...d.auth } as Record<string, unknown>;
  const savedAuth = (saved?.auth ?? { type: 'none' }) as Record<string, unknown>;
  for (const m of SECRET_MEMBERS[d.auth.type] ?? []) {
    const v = auth[m];
    if (typeof v === 'string' && v !== '' && !isPlaceholder(v)) {
      auth[m] = storable('auth', m, v, savedAuth.type === d.auth.type ? savedAuth[m] : undefined);
    }
  }
  const rows = (where: 'headers' | 'query'): ApiKeyVal[] =>
    d[where].map((r) => {
      if (!sensitiveKey(r.key) || r.value === '' || isPlaceholder(r.value)) return r;
      // The saved request's own row (already persisted daemon-side) is the
      // only form written; an unsaved credential is not.
      const stored = saved?.[where].find((s) => sameKey(s.key, r.key));
      return { ...r, value: storable(where, r.key, r.value, stored?.value) as string };
    });
  return { ...d, auth: auth as unknown as ApiAuth, headers: rows('headers'), query: rows('query'), lost };
}

/** Those of `lost` that are still blank in `d` (not typed again, not removed). */
export function stillLost(d: SecretBearing, lost: readonly LostCredential[]): LostCredential[] {
  return lost.filter(({ in: where, key }) => (where === 'auth'
    ? (d.auth as unknown as Record<string, unknown>)[key] === ''
    : d[where].some((r) => r.value === '' && sameKey(r.key, key))));
}

/** `d` with its `lost` credentials taken from `saved`, the version it came from. */
export function refillCredentials<T extends SecretBearing>(d: T, lost: readonly LostCredential[], saved: SecretBearing): T {
  const missing = stillLost(d, lost);
  const isMissing = (where: LostCredential['in'], key: string) => missing.some((l) => l.in === where && sameKey(l.key, key));
  const auth = { ...d.auth } as Record<string, unknown>;
  if (saved.auth.type === d.auth.type) {
    const savedAuth = saved.auth as unknown as Record<string, unknown>;
    for (const m of Object.keys(auth)) if (isMissing('auth', m)) auth[m] = savedAuth[m] ?? '';
  }
  const rows = (where: 'headers' | 'query'): ApiKeyVal[] =>
    d[where].map((r) => {
      if (r.value !== '' || !isMissing(where, r.key)) return r;
      return { ...r, value: saved[where].find((s) => sameKey(s.key, r.key))?.value ?? '' };
    });
  return { ...d, auth: auth as unknown as ApiAuth, headers: rows('headers'), query: rows('query') };
}

/** Undo the daemon's history masking for a replay: a `***` secret member or
 *  credential row is refilled from `saved` (the saved request the entry ran,
 *  when it still exists — its Keychain markers resolve server-side), else
 *  blanked (rows also disabled) so the person re-enters it. The literal `***`
 *  is NEVER sent as a credential. `blanked` reports whether anything was. */
export function unmaskHistory(
  snap: SecretBearing,
  saved?: SecretBearing,
): SecretBearing & { blanked: boolean } {
  let blanked = false;
  const a = { ...snap.auth } as Record<string, unknown>;
  const savedAuth = (saved?.auth ?? { type: 'none' }) as Record<string, unknown>;
  for (const m of SECRET_MEMBERS[snap.auth.type] ?? []) {
    if (a[m] !== MASK) continue;
    if (savedAuth.type === snap.auth.type && savedAuth[m] !== undefined && savedAuth[m] !== MASK) {
      a[m] = savedAuth[m];
    } else {
      a[m] = '';
      blanked = true;
    }
  }
  const rows = (list: ApiKeyVal[], savedRows: ApiKeyVal[] | undefined): ApiKeyVal[] =>
    list.map((r) => {
      if (r.value !== MASK) return { ...r };
      const stored = savedRows?.find((s) => sameKey(s.key, r.key));
      if (stored && stored.value !== MASK) return { ...r, value: stored.value };
      blanked = true;
      return { ...r, value: '', enabled: false };
    });
  const headers = rows(snap.headers, saved?.headers);
  const query = rows(snap.query, saved?.query);
  return { auth: a as unknown as ApiAuth, headers, query, blanked };
}

/** Copy of a draft for "Duplicate": Keychain markers belong to the ORIGINAL
 *  request's Keychain item, so they are blanked (the person re-enters them, or
 *  keeps using `{{variables}}`); plaintext and `{{var}}` values are kept.
 *  `blanked` reports whether anything was cleared. */
export function forDuplicate<T extends SecretBearing>(d: T): T & { blanked: boolean } {
  let blanked = false;
  const auth = { ...d.auth } as Record<string, unknown>;
  delete auth.saved; // the daemon's mark beside a saved login: the link itself is copied
  for (const m of SECRET_MEMBERS[d.auth.type] ?? []) {
    const v = auth[m];
    if (typeof v === 'object' && v !== null && typeof (v as { $secret?: unknown }).$secret === 'string') {
      auth[m] = '';
      blanked = true;
    }
  }
  return {
    ...d,
    auth: auth as unknown as ApiAuth,
    headers: d.headers.map((r) => ({ ...r })),
    query: d.query.map((r) => ({ ...r })),
    blanked,
  };
}
