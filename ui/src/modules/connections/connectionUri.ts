// Paste-a-URI import for the New connection form (ConnectionForm.svelte):
// a standard connection URI (mysql://, postgres://, redis://, mongodb://,
// clickhouse://, ssh://) read into the form's fields. Pure — unit-tested in
// ui/unit/connectionUri.test.ts.

import type { ConnectionKind } from '../../lib/api/types';

/** `decodeURIComponent` that never throws: a malformed escape (`%zz`) keeps
 *  the raw text instead of aborting the import with an uncaught error. */
function safeDecode(v: string): string {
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

const KIND_OF_SCHEME: Record<string, ConnectionKind> = {
  mysql: 'mysql',
  'mysql+tcp': 'mysql',
  postgres: 'postgres',
  postgresql: 'postgres',
  'postgres+tcp': 'postgres',
  redis: 'redis',
  rediss: 'redis',
  mongodb: 'mongodb',
  'mongodb+srv': 'mongodb',
  clickhouse: 'clickhouse',
  'clickhouse+https': 'clickhouse',
  'clickhouse+http': 'clickhouse',
  ssh: 'ssh',
};

/** What a URI fills in. MongoDB keeps its whole string (`connString`, the
 *  password moved to `secret`); the others fill host / port / user / db. */
export interface ParsedUri {
  kind: ConnectionKind;
  host?: string;
  port?: string;
  user?: string;
  secret?: string;
  db?: string;
  connString?: string;
  tlsMode?: 'required' | 'disabled';
  tlsVerify?: boolean;
  /** Query options the form has no field for (the person reviews them). */
  ignored: string[];
  /** A suggested name: "host/db" or "host". */
  name?: string;
}

/** Extract explicit `:port` from the raw authority segment when WHATWG `http:`
 *  URL parsing normalises default port `:80` away. */
function explicitAuthorityPort(raw: string, schemeLen: number): string | null {
  const rest = raw.slice(schemeLen + 3);
  const end = rest.search(/[/?#]/);
  const authority = end < 0 ? rest : rest.slice(0, end);
  const at = authority.lastIndexOf('@');
  const hostPort = at >= 0 ? authority.slice(at + 1) : authority;
  const m = hostPort.startsWith('[') ? /\]:(\d+)$/.exec(hostPort) : /:(\d+)$/.exec(hostPort);
  return m ? m[1] : null;
}

/** Read a pasted URI; `{ error }` says why it couldn't (shown inline). */
export function parseConnectionUri(raw: string): ParsedUri | { error: string } | null {
  const s = raw.trim();
  if (!s) return null;
  const schemeMatch = /^([a-z][a-z0-9+.-]*):\/\//i.exec(s);
  if (!schemeMatch) {
    return {
      error: s.includes('@')
        ? 'Couldn’t read this connection URL. Percent-encode / ? # @ in the password (for example %2F for /).'
        : 'Couldn’t read this connection URL. Start it with a scheme, for example mysql://host:3306/db.',
    };
  }
  const scheme = schemeMatch[1].toLowerCase();
  const kind = KIND_OF_SCHEME[scheme];
  if (!kind) {
    return { error: `Couldn’t read this connection URL: “${scheme}://” isn’t a scheme Otto knows. Use mysql, postgres, redis, mongodb, clickhouse or ssh.` };
  }

  let url: URL;
  try {
    // Chrome before 130 reads a non-special scheme (mysql:, redis:, …) as an
    // opaque path — no host, port or user — so the authority is read as http.
    url = new URL(`http:${s.slice(scheme.length + 1)}`);
  } catch {
    // MongoDB replica-set seed lists (`mongodb://u:p@h1:27017,h2:27017/db?…`)
    // carry commas in the authority, which WHATWG `http:` rejects as a host.
    // Only take this path when the authority before any `/` contains a comma
    // and every seed host parses cleanly, so an unencoded `/` in the password
    // (`app:pa/ss@h/db`) still produces the percent-encode error below.
    if (kind === 'mongodb') {
      const rest = s.slice(scheme.length + 3);
      const pathIdx = rest.search(/[/?#]/);
      const authority = pathIdx < 0 ? rest : rest.slice(0, pathIdx);
      const at = authority.lastIndexOf('@');
      const hostsRaw = at >= 0 ? authority.slice(at + 1) : authority;
      if (hostsRaw.includes(',')) {
        const seedHosts = hostsRaw.split(',').map((h) => h.trim()).filter(Boolean);
        let validSeeds = seedHosts.length > 0;
        let firstUrl: URL | null = null;
        for (const h of seedHosts) {
          try {
            const parsed = new URL(`http://${h}`);
            if (!parsed.hostname) validSeeds = false;
            if (!firstUrl) firstUrl = parsed;
          } catch {
            validSeeds = false;
          }
        }
        if (validSeeds && firstUrl) {
          const split = splitUriPassword(s);
          const tail = pathIdx < 0 ? '' : rest.slice(pathIdx);
          const tailUrl = new URL(`http://${firstUrl.host}${tail}`);
          const dbPart = tailUrl.pathname.replace(/^\//, '').split('/')[0] ?? '';
          const out: ParsedUri = {
            kind,
            ignored: [],
            secret: split?.password ?? '',
            connString: split ? split.template : s,
          };
          const ssl = tailUrl.searchParams.get('sslmode') ?? tailUrl.searchParams.get('tls') ?? tailUrl.searchParams.get('ssl');
          if (ssl && ['true', '1', 'require', 'verify-ca', 'verify-full'].includes(ssl)) out.tlsMode = 'required';
          if (ssl && ['false', '0', 'disable'].includes(ssl)) out.tlsMode = 'disabled';
          if (tailUrl.searchParams.get('tlsAllowInvalidCertificates') === 'true') out.tlsVerify = false;
          const firstHost = firstUrl.hostname.replace(/^\[(.*)\]$/, '$1');
          if (firstHost) out.name = dbPart ? `${firstHost}/${dbPart}` : firstHost;
          return out;
        }
      }
    }
    // The usual cause with credentials: an unencoded `/ ? # @` in the
    // password cuts the authority short (`app:pa/ss@h` → port `pa`).
    return {
      error: s.includes('@')
        ? 'Couldn’t read this connection URL. Percent-encode / ? # @ in the password (for example %2F for /).'
        : 'Couldn’t read this connection URL. Start it with a scheme, for example mysql://host:3306/db.',
    };
  }
  const out: ParsedUri = { kind, ignored: [] };
  const dbPart = url.pathname.replace(/^\//, '').split('/')[0];
  if (kind === 'mongodb') {
    const split = splitUriPassword(s);
    out.secret = split?.password ?? '';
    out.connString = split ? split.template : s;
  } else {
    // An IPv6 literal comes back as "[::1]"; the drivers want the bare address.
    if (url.hostname) out.host = url.hostname.replace(/^\[(.*)\]$/, '$1');
    const rawPort = url.port || explicitAuthorityPort(s, scheme.length);
    if (rawPort) out.port = rawPort;
    if (url.username) out.user = safeDecode(url.username);
    if (url.password) out.secret = safeDecode(url.password);
    // The first path segment is the database/db-index.
    if (dbPart) out.db = safeDecode(dbPart);
  }
  if (scheme === 'rediss' || scheme === 'clickhouse+https') out.tlsMode = 'required';
  const ssl = url.searchParams.get('sslmode') ?? url.searchParams.get('tls') ?? url.searchParams.get('ssl');
  if (ssl && ['true', '1', 'require', 'verify-ca', 'verify-full'].includes(ssl)) out.tlsMode = 'required';
  if (ssl && ['false', '0', 'disable'].includes(ssl)) out.tlsMode = 'disabled';
  if (url.searchParams.get('tlsAllowInvalidCertificates') === 'true') out.tlsVerify = false;
  if (kind !== 'mongodb') {
    const supported = new Set(['sslmode', 'tls', 'ssl', 'tlsAllowInvalidCertificates']);
    out.ignored = [...url.searchParams.keys()].filter((key) => !supported.has(key));
  }
  if (url.hostname) out.name = dbPart ? `${url.hostname}/${dbPart}` : url.hostname;
  return out;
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
