// The Connections list offers Copy URI. Keep the form-only paste parser
// in the lazy ConnectionForm chunk, sharing the formatting helpers.
/** `decodeURIComponent` that never throws: a malformed escape (`%zz`) keeps
 *  the raw text instead of aborting the import with an uncaught error. */
export function safeDecode(v: string): string {
  try {
    return decodeURIComponent(v);
  } catch {
    return v;
  }
}

/** Split the password out of a URI's RAW text (scheme://user:PASS@hosts/…):
 *  the template keeps every other byte as pasted. `URL.password` can't be
 *  used to find it — WHATWG re-encodes characters like `^ { } | " < > \` and
 *  space, so a replace on its form missed and left the cleartext password in
 *  the visible connection-string field. */
export function splitUriPassword(text: string): { template: string; password: string } | null {
  const start = text.indexOf('://');
  if (start < 0) return null;
  const authStart = start + 3;
  const rest = text.slice(authStart);
  const end = rest.search(/[/?#]/);
  const authority = end < 0 ? rest : rest.slice(0, end);
  let at = authority.lastIndexOf('@');
  if (at < 0 && end >= 0) {
    // An unencoded `/` in the password (`app:12/ss@h/db` — WHATWG parses
    // it as host `app`, port `12`) ends the authority early. The real
    // separator is then the first `@` past that cut which comes before any
    // query: an `@` inside `?appName=a@b` is an option value, not userinfo.
    const query = rest.search(/[?#]/);
    const later = rest.indexOf('@', end);
    if (later >= 0 && (query < 0 || later < query)) at = later;
  }
  if (at < 0) return null;
  const userinfo = rest.slice(0, at);
  const colon = userinfo.indexOf(':');
  if (colon < 0) return null;
  return {
    template: text.slice(0, authStart) + userinfo.slice(0, colon) + ':{secret}' + text.slice(authStart + at),
    password: safeDecode(userinfo.slice(colon + 1)),
  };
}

/** Build a shareable connection URI with credentials omitted (never includes password). */
export function connectionUriWithoutPassword(c: { kind: string; params?: Record<string, unknown> | null }): string | null {
  const p = (c.params ?? {}) as Record<string, unknown>;
  if (c.kind === 'custom') return null;
  if (c.kind === 'mongodb') {
    const raw = String(p.conn_string ?? '').trim();
    if (!raw) return null;
    const split = splitUriPassword(raw);
    return split ? split.template.replace(':{secret}@', '@') : raw;
  }
  const hostRaw = String(p.host ?? '').trim();
  if (!hostRaw) return null;
  const host = hostRaw.includes(':') && !hostRaw.startsWith('[') ? `[${hostRaw}]` : hostRaw;
  const port = p.port !== undefined && p.port !== null && String(p.port) !== '' ? `:${p.port}` : '';
  const user = String(p.user ?? '').trim();
  const db = String(p.db ?? p.database ?? '').trim();
  const tls = (p.tls as Record<string, unknown> | undefined) ?? undefined;
  const tlsOn = tls?.mode === 'required' || tls?.mode === 'preferred' || p.secure === true;
  const scheme =
    c.kind === 'redis' ? (tlsOn ? 'rediss' : 'redis')
    : c.kind === 'clickhouse' ? (tlsOn ? 'clickhouse+https' : 'clickhouse')
    : c.kind === 'postgres' ? 'postgresql'
    : c.kind;
  const authPart = user ? `${encodeURIComponent(user)}@` : '';
  const dbPart = db ? `/${encodeURIComponent(db)}` : '';
  return `${scheme}://${authPart}${host}${port}${dbPart}`;
}
