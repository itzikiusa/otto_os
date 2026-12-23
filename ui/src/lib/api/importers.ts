// Import API collections from Postman (v2.1), OpenAPI 3 (JSON or YAML), and HAR
// into Otto's collection/request model. All parsing is client-side.

import type { ApiAuth, ApiBodyMode, ApiKeyVal, ApiCollection, ApiRequest, ApiRequestExtras } from './types';
import { isSecretRef } from './types';
import { routeLabel } from './k8sRoute';
import { messageColumns, sanitizeMessage, withoutHeaderSecrets } from './messageShape';
import type { ExportRequest } from './savedParts';
import { langLabel, scriptLang, scriptText, storedScripts } from './scriptLangs';
import { safeJsonParseResult } from '../safeJson.ts';

type JwtAuth = Extract<ApiAuth, { type: 'jwt' }>;

export interface ImportedRequest {
  folderPath: string[];
  name: string;
  method: string;
  url: string;
  headers: ApiKeyVal[];
  query: ApiKeyVal[];
  body_mode: ApiBodyMode;
  body: string;
  auth: ApiAuth;
  /** Durable extras (scripts / docs / settings / GraphQL variables) — round-
   * trips through the Postman export so git-synced collections stay lossless. */
  extras?: ApiRequestExtras | null;
}

export interface ImportedCollection {
  name: string;
  format: 'postman' | 'openapi' | 'har';
  requests: ImportedRequest[];
}

/** A Postman environment export (`*.postman_environment.json`) — becomes an
 * Otto API environment. File exports usually blank secret values, but the
 * Postman ACCOUNT sync returns them: every `type: "secret"` variable (and any
 * credential-named one, mirroring the daemon's `secret_shaped`) is listed in
 * `secretKeys`, so the import stores it in the Keychain — never as a plain
 * variable in the state DB. */
export interface ImportedEnvironment {
  format: 'postman-env';
  name: string;
  variables: Record<string, string>;
  /** Keys of `variables` that are secrets (Keychain-backed on import). */
  secretKeys?: string[];
}

/** Variable names that carry credentials — mirrors the daemon's
 *  `api_secrets::secret_shaped`. */
export function secretShapedName(key: string): boolean {
  const k = key.toLowerCase();
  return ['token', 'secret', 'passw', 'apikey', 'api_key', 'api-key', 'authorization', 'credential'].some((s) =>
    k.includes(s),
  );
}

export type ImportedDoc = ImportedCollection | ImportedEnvironment;

const kv = (key: string, value: string): ApiKeyVal => ({ key, value, enabled: true });

const NOT_A_DOCUMENT = 'File is not valid JSON or YAML';

/** A file's text as JSON, else as YAML. The YAML parser loads only for text
 *  that is not JSON; a failed load of it throws its own error. */
async function parseText(text: string): Promise<unknown> {
  const json = safeJsonParseResult(text);
  if (json.ok) return json.value;
  const { parse } = await import('yaml');
  try {
    // `merge`: shared blocks pulled in with `<<: *common`, off by default in YAML 1.2.
    return parse(text, { merge: true });
  } catch (cause) {
    throw new Error(NOT_A_DOCUMENT, { cause });
  }
}

/** `readOpenApi` reads an OpenAPI / Swagger text (the daemon does: it follows
 *  shared schemas and converts Swagger 2); without it the paths alone are read. */
export async function detectAndParse(
  input: string | Record<string, unknown>,
  filename: string,
  readOpenApi?: (text: string) => Promise<ImportedCollection>,
): Promise<ImportedDoc> {
  const doc = typeof input === 'string' ? await parseText(input) : input;
  if (!doc || typeof doc !== 'object' || Array.isArray(doc)) throw new Error(NOT_A_DOCUMENT);
  const json = doc as Record<string, unknown>;
  if (json.info && Array.isArray(json.item)) return parsePostman(json);
  if (json.openapi || json.swagger) {
    return readOpenApi && typeof input === 'string' ? readOpenApi(input) : parseOpenApi(json);
  }
  if (json.log && (json.log as { entries?: unknown }).entries) return parseHar(json, filename);
  if (Array.isArray(json.values) && (json.name || json._postman_variable_scope)) {
    return parsePostmanEnvironment(json);
  }
  throw new Error(
    'Unrecognized format — expected Postman (collection or environment), OpenAPI, or HAR',
  );
}

/** Postman environment export: `{ name, values: [{key, value, enabled}] }`.
 * Disabled entries are skipped; values are coerced to strings. */
function parsePostmanEnvironment(doc: Record<string, unknown>): ImportedEnvironment {
  const variables: Record<string, string> = {};
  const secretKeys: string[] = [];
  for (const raw of doc.values as unknown[]) {
    const v = raw as { key?: string; value?: unknown; enabled?: boolean; type?: string };
    if (!v.key || v.enabled === false) continue;
    const value = v.value == null ? '' : String(v.value);
    variables[v.key] = value;
    // An empty secret has nothing to protect; it stays a plain (blank) variable
    // the user can fill in and mark secret later.
    if (value !== '' && (v.type === 'secret' || secretShapedName(v.key)) && !secretKeys.includes(v.key)) {
      secretKeys.push(v.key);
    }
  }
  return {
    format: 'postman-env',
    name: String(doc.name ?? 'Imported Environment'),
    variables,
    secretKeys,
  };
}

/** The environment-create request for an import: secret variables travel
 *  ONLY in the write-only `secret_values` (the daemon moves them to the
 *  Keychain and strips them from the row). */
export function environmentUpsertFor(env: ImportedEnvironment): {
  name: string;
  variables: Record<string, string>;
  secret_keys: string[];
  secret_values: Record<string, string>;
} {
  const secretKeys = env.secretKeys ?? [];
  const variables: Record<string, string> = {};
  const secretValues: Record<string, string> = {};
  for (const [key, value] of Object.entries(env.variables)) {
    if (secretKeys.includes(key)) secretValues[key] = value;
    else variables[key] = value;
  }
  return { name: env.name, variables, secret_keys: secretKeys, secret_values: secretValues };
}

// ── Postman v2.1 ────────────────────────────────────────────────────────────

function parsePostman(doc: Record<string, unknown>): ImportedCollection {
  const info = (doc.info ?? {}) as { name?: string };
  const requests: ImportedRequest[] = [];
  const walk = (items: unknown[], path: string[]): void => {
    for (const raw of items) {
      const item = raw as Record<string, unknown>;
      if (Array.isArray(item.item)) {
        walk(item.item, [...path, String(item.name ?? 'Folder')]);
      } else if (item.request) {
        requests.push(pmRequest(item, path));
      }
    }
  };
  walk(doc.item as unknown[], []);
  return { name: info.name ?? 'Imported Collection', format: 'postman', requests };
}

function pmRequest(item: Record<string, unknown>, path: string[]): ImportedRequest {
  const req = item.request as Record<string, unknown>;
  const method = String(req.method ?? 'GET').toUpperCase();
  const urlRaw = req.url;
  let url = '';
  const query: ApiKeyVal[] = [];
  if (typeof urlRaw === 'string') url = urlRaw;
  else if (urlRaw && typeof urlRaw === 'object') {
    const u = urlRaw as { raw?: string; query?: { key?: string; value?: string; disabled?: boolean }[] };
    url = u.raw ?? '';
    for (const q of u.query ?? []) query.push({ key: q.key ?? '', value: q.value ?? '', enabled: !q.disabled });
  }
  // strip query string off raw url (Postman duplicates it in .query)
  if (query.length && url.includes('?')) url = url.split('?')[0];

  const headers: ApiKeyVal[] = [];
  for (const h of (req.header as { key?: string; value?: string; disabled?: boolean }[]) ?? []) {
    headers.push({ key: h.key ?? '', value: h.value ?? '', enabled: !h.disabled });
  }

  let body_mode: ApiBodyMode = 'none';
  let body = '';
  const b = req.body as Record<string, unknown> | undefined;
  if (b) {
    if (b.mode === 'raw') {
      body = String(b.raw ?? '');
      const lang = ((b.options as { raw?: { language?: string } })?.raw?.language ?? '').toLowerCase();
      body_mode = lang === 'json' || body.trim().startsWith('{') || body.trim().startsWith('[') ? 'json' : 'raw';
    } else if (b.mode === 'urlencoded') {
      body_mode = 'form';
      body = ((b.urlencoded as { key?: string; value?: string; disabled?: boolean }[]) ?? [])
        .filter((p) => !p.disabled)
        .map((p) => `${encodeURIComponent(p.key ?? '')}=${encodeURIComponent(p.value ?? '')}`).join('&');
    } else if (b.mode === 'formdata') {
      body_mode = 'multipart';
      body = JSON.stringify(((b.formdata as { key?: string; value?: string; type?: string; src?: string; disabled?: boolean }[]) ?? [])
        .filter((p) => !p.disabled)
        .map((p) => {
          if (p.type === 'file') {
            const rawSrc = typeof p.src === 'string' ? p.src : '';
            const filename = rawSrc.split(/[/\\]/).pop() || 'file';
            return { key: p.key ?? '', type: 'file', value: '', filename, missing_content: true };
          }
          return { key: p.key ?? '', type: 'text', value: p.value ?? '' };
        }));
    } else if (b.mode === 'graphql') {
      body_mode = 'graphql';
      body = String((b.graphql as { query?: string })?.query ?? '');
    }
  }

  const extras = pmExtras(item, req, b);
  return {
    folderPath: path,
    name: String(item.name ?? `${method} ${url}`),
    method, url, headers, query, body_mode, body,
    auth: pmAuth(req.auth),
    extras,
    ...(extras?.message ? messageColumns(extras.message) : {}),
  };
}

/** Rebuild Otto's `extras` from a Postman item (events / description /
 * graphql variables / protocolProfileBehavior), so an exported collection
 * imports back without losing scripts, docs or settings. */
function pmExtras(
  item: Record<string, unknown>,
  req: Record<string, unknown>,
  body: Record<string, unknown> | undefined,
): ApiRequestExtras | null {
  const extras: ApiRequestExtras = { v: 1 };
  let any = false;
  for (const ev of (item.event as { listen?: string; script?: { exec?: string[] | string } }[]) ?? []) {
    const exec = ev.script?.exec;
    const code = Array.isArray(exec) ? exec.join('\n') : String(exec ?? '');
    if (!code.trim()) continue;
    extras.scripts = extras.scripts ?? {};
    if (ev.listen === 'prerequest') { extras.scripts.pre = code; any = true; }
    else if (ev.listen === 'test') { extras.scripts.post = code; any = true; }
  }
  const desc = req.description;
  const descText = typeof desc === 'string' ? desc : String((desc as { content?: string })?.content ?? '');
  if (descText.trim()) { extras.docs_md = descText; any = true; }
  const gqlVars = (body?.graphql as { variables?: string })?.variables;
  if (typeof gqlVars === 'string' && gqlVars.trim()) { extras.graphql_variables = gqlVars; any = true; }
  const ppb = item.protocolProfileBehavior as { followRedirects?: boolean; strictSSL?: boolean } | undefined;
  const otto = (item._otto as { settings?: ApiRequestExtras['settings'] })?.settings;
  if (ppb || otto) {
    extras.settings = {
      timeout_ms: otto?.timeout_ms ?? null,
      follow_redirects: ppb?.followRedirects ?? otto?.follow_redirects ?? true,
      tls_verify: ppb?.strictSSL ?? otto?.tls_verify ?? true,
    };
    any = true;
  }
  const scripts = ottoScripts((item._otto as { scripts?: unknown } | undefined)?.scripts);
  if (scripts) { extras.scripts = scripts; any = true; }
  const message = (item._otto as { message?: unknown } | undefined)?.message;
  if (message) { extras.transport = 'message'; extras.message = sanitizeMessage(message); any = true; }
  return any ? extras : null;
}

/** Both scripts as Otto wrote them, when one isn't JavaScript: Postman's own
 *  place then only says so. */
function ottoScripts(raw: unknown): ApiRequestExtras['scripts'] {
  const s = (typeof raw === 'object' && raw !== null ? raw : {}) as Record<string, unknown>;
  const text = (v: unknown): string => (typeof v === 'string' ? v : '');
  return storedScripts(scriptText(text(s.pre), s.pre_lang), scriptText(text(s.post), s.post_lang));
}

/** A script as Postman runs it: JavaScript, or the line that says what it was. */
function pmScript(code: string, lang: unknown): { type: string; exec: string[] } {
  const exec = scriptLang(lang) ? [`// Left out: this script is in ${langLabel(scriptLang(lang))} and runs only in Otto.`] : code.split('\n');
  return { type: 'text/javascript', exec };
}

function pmAuth(auth: unknown): ApiAuth {
  const a = auth as {
    type?: string;
    bearer?: { key?: string; value?: string }[];
    basic?: { key?: string; value?: string }[];
    apikey?: { key?: string; value?: string }[];
    oauth2?: { key?: string; value?: string }[];
    jwt?: { key?: string; value?: unknown }[];
  } | undefined;
  if (!a?.type) return { type: 'none' };
  const field = (list: { key?: string; value?: unknown }[] | undefined, k: string) =>
    String((list ?? []).find((x) => x.key === k)?.value ?? '');
  if (a.type === 'bearer') {
    const token = (a.bearer ?? []).find((x) => x.key === 'token' || x.value)?.value ?? '';
    return { type: 'bearer', token: String(token) };
  }
  if (a.type === 'basic') {
    return { type: 'basic', username: field(a.basic, 'username'), password: field(a.basic, 'password') };
  }
  if (a.type === 'apikey') {
    const loc = field(a.apikey, 'in').toLowerCase() === 'query' ? 'query' : 'header';
    return { type: 'api_key', in: loc, key: field(a.apikey, 'key'), value: field(a.apikey, 'value') };
  }
  if (a.type === 'jwt') {
    // `algorithm`, `secret`, `payload` and `headerPrefix` are Postman's own names.
    const algorithm = field(a.jwt, 'algorithm') as JwtAuth['algorithm'], minutes = Number(field(a.jwt, 'expiresInMinutes'));
    const encoding = field(a.jwt, 'keyEncoding') as JwtAuth['key_encoding'];
    const prefix = (a.jwt ?? []).find((x) => x.key === 'headerPrefix')?.value;
    return {
      type: 'jwt',
      algorithm: ['HS384', 'HS512', 'RS256', 'ES256'].includes(algorithm) ? algorithm : 'HS256',
      signing_key: field(a.jwt, 'secret') || field(a.jwt, 'privateKey'),
      key_encoding: encoding === 'base64' || encoding === 'base64-decoded' ? encoding : field(a.jwt, 'isSecretBase64Encoded') === 'true' ? 'base64-decoded' : 'text',
      subject: field(a.jwt, 'subject'),
      expires_in_minutes: minutes > 0 ? minutes : 5,
      claims: field(a.jwt, 'payload'),
      header: field(a.jwt, 'headerName'),
      prefix: typeof prefix === 'string' ? prefix : 'Bearer',
    };
  }
  if (a.type === 'oauth2') {
    const accessToken = field(a.oauth2, 'accessToken');
    const tokenType = field(a.oauth2, 'tokenType') || 'Bearer';
    const tokenUrl = field(a.oauth2, 'accessTokenUrl');
    const authUrl = field(a.oauth2, 'authUrl');
    const clientId = field(a.oauth2, 'clientId');
    const clientSecret = field(a.oauth2, 'clientSecret');
    const scope = field(a.oauth2, 'scope');
    const username = field(a.oauth2, 'username');
    const password = field(a.oauth2, 'password');
    const refreshToken = field(a.oauth2, 'refreshToken');
    const rawGrant = field(a.oauth2, 'grant_type');
    const grant = rawGrant === 'authorization_code' || rawGrant === 'password' || rawGrant === 'refresh_token' || rawGrant === 'client_credentials'
      ? rawGrant
      : 'client_credentials';
    return {
      type: 'oauth2',
      grant,
      ...(authUrl ? { authorization_url: authUrl } : {}),
      token_url: tokenUrl,
      client_id: clientId,
      client_secret: clientSecret,
      scope,
      username,
      password,
      refresh_token: refreshToken,
      access_token: accessToken,
      token_type: tokenType,
    };
  }
  return { type: 'none' };
}

// ── OpenAPI 3 ───────────────────────────────────────────────────────────────

function parseOpenApi(doc: Record<string, unknown>): ImportedCollection {
  // YAML reads unquoted digits (`title: 2026`, `tags: [2024]`) as numbers;
  // every name the daemon stores must be text.
  const info = (doc.info ?? {}) as { title?: unknown };
  const servers = (doc.servers as { url?: string }[]) ?? [];
  const base = servers[0]?.url ?? '';
  const paths = (doc.paths ?? {}) as Record<string, Record<string, unknown> | null>;
  const requests: ImportedRequest[] = [];
  const METHODS = ['get', 'post', 'put', 'patch', 'delete', 'head', 'options'];
  for (const [path, ops] of Object.entries(paths)) {
    for (const m of METHODS) {
      const op = ops?.[m] as Record<string, unknown> | undefined;
      if (!op) continue;
      const headers: ApiKeyVal[] = [];
      const query: ApiKeyVal[] = [];
      for (const param of (op.parameters as { in?: string; name?: unknown }[]) ?? []) {
        if (param.in === 'header') headers.push(kv(String(param.name ?? ''), ''));
        else if (param.in === 'query') query.push(kv(String(param.name ?? ''), ''));
      }
      let body_mode: ApiBodyMode = 'none';
      let body = '';
      const rb = (op.requestBody as { content?: Record<string, { example?: unknown; schema?: unknown }> })?.content;
      if (rb && rb['application/json']) {
        body_mode = 'json';
        const ex = rb['application/json'].example;
        body = ex !== undefined ? JSON.stringify(ex, null, 2) : '{\n  \n}';
        headers.push(kv('Content-Type', 'application/json'));
      }
      const tag = (op.tags as unknown[] | undefined)?.[0];
      requests.push({
        folderPath: tag == null ? [] : [String(tag)],
        name: String(op.summary ?? op.operationId ?? `${m.toUpperCase()} ${path}`),
        method: m.toUpperCase(),
        url: base + path,
        headers, query, body_mode, body, auth: { type: 'none' },
      });
    }
  }
  return { name: String(info.title ?? 'OpenAPI Import'), format: 'openapi', requests };
}

// ── HAR ─────────────────────────────────────────────────────────────────────

function parseHar(doc: Record<string, unknown>, filename: string): ImportedCollection {
  const entries = ((doc.log as { entries?: unknown[] }).entries ?? []) as Record<string, unknown>[];
  const requests: ImportedRequest[] = [];
  for (const e of entries) {
    const req = e.request as Record<string, unknown>;
    if (!req) continue;
    const url = String(req.url ?? '');
    const headers: ApiKeyVal[] = ((req.headers as { name?: string; value?: string }[]) ?? [])
      .filter((h) => !(h.name ?? '').startsWith(':'))
      .map((h) => kv(h.name ?? '', h.value ?? ''));
    const query: ApiKeyVal[] = ((req.queryString as { name?: string; value?: string }[]) ?? []).map((q) => kv(q.name ?? '', q.value ?? ''));
    const post = req.postData as { text?: string; mimeType?: string } | undefined;
    let body_mode: ApiBodyMode = 'none';
    let body = '';
    if (post?.text) {
      body = post.text;
      body_mode = (post.mimeType ?? '').includes('json') ? 'json' : (post.mimeType ?? '').includes('urlencoded') ? 'form' : 'raw';
    }
    let name = url;
    try { name = `${req.method} ${new URL(url).pathname}`; } catch { /* keep */ }
    requests.push({ folderPath: [], name: String(name), method: String(req.method ?? 'GET').toUpperCase(), url: url.split('?')[0], headers, query, body_mode, body, auth: { type: 'none' } });
  }
  return { name: filename.replace(/\.har$/i, '') || 'HAR Import', format: 'har', requests };
}

// ── Export → Postman v2.1 ─────────────────────────────────────────────────────

/** Build a Postman v2.1 collection document for one root collection in O(C + R). */
export function collectionToPostman(
  rootId: string,
  collections: ApiCollection[],
  requests: ApiRequest[],
): Record<string, unknown> {
  const childrenByParent = new Map<string | null, ApiCollection[]>();
  let root: ApiCollection | undefined;
  for (const c of collections) {
    if (c.id === rootId) root = c;
    const pid = c.parent_id ?? null;
    let bucket = childrenByParent.get(pid);
    if (!bucket) { bucket = []; childrenByParent.set(pid, bucket); }
    bucket.push(c);
  }
  const reqsByCol = new Map<string | null, ApiRequest[]>();
  for (const r of requests) {
    const cid = r.collection_id ?? null;
    let bucket = reqsByCol.get(cid);
    if (!bucket) { bucket = []; reqsByCol.set(cid, bucket); }
    bucket.push(r);
  }
  const buildItems = (parentId: string): unknown[] => {
    const folders = (childrenByParent.get(parentId) ?? []).map((c) => ({
      name: c.name,
      item: buildItems(c.id),
    }));
    const reqs = (reqsByCol.get(parentId) ?? []).map((r) => pmItem(r));
    return [...folders, ...reqs];
  };
  return {
    info: {
      name: root?.name ?? 'Collection',
      schema: 'https://schema.getpostman.com/json/collection/v2.1.0/collection.json',
    },
    item: buildItems(rootId),
  };
}

function pmItem(r: ApiRequest): Record<string, unknown> {
  const header = (r.headers as ApiKeyVal[]).map((h) => ({ key: h.key, value: h.value, disabled: h.enabled === false }));
  const query = (r.query as ApiKeyVal[]).map((q) => ({ key: q.key, value: q.value, disabled: q.enabled === false }));
  const rawUrl = query.length ? `${r.url}?${query.map((q) => `${q.key}=${q.value}`).join('&')}` : r.url;
  const request: Record<string, unknown> = {
    method: r.method,
    header,
    url: { raw: rawUrl, query },
  };
  if (r.body_mode !== 'none' && r.body) {
    if (r.body_mode === 'json' || r.body_mode === 'raw') {
      request.body = { mode: 'raw', raw: r.body, options: { raw: { language: r.body_mode === 'json' ? 'json' : 'text' } } };
    } else if (r.body_mode === 'form') {
      const safeDec = (s: string) => { try { return decodeURIComponent(s); } catch { return s; } };
      request.body = { mode: 'urlencoded', urlencoded: r.body.split('&').filter(Boolean).map((p) => {
        const eq = p.indexOf('=');
        const k = eq === -1 ? p : p.slice(0, eq);
        const v = eq === -1 ? '' : p.slice(eq + 1);
        return { key: safeDec(k), value: safeDec(v) };
      }) };
    } else if (r.body_mode === 'multipart') {
      const parsedRows = safeJsonParseResult<{ key?: string; type?: string; value?: string; filename?: string }[]>(r.body);
      if (parsedRows.ok) {
        if (Array.isArray(parsedRows.value)) {
          request.body = {
            mode: 'formdata',
            formdata: parsedRows.value.map((row) =>
              row.type === 'file'
                ? { key: row.key ?? '', type: 'file', src: row.filename || '' }
                : { key: row.key ?? '', type: 'text', value: row.value ?? '' },
            ),
          };
        }
      } else {
        request.body = { mode: 'raw', raw: r.body };
      }
    } else if (r.body_mode === 'graphql') {
      request.body = { mode: 'graphql', graphql: { query: r.body } };
    }
  }
  const auth = r.auth as ApiAuth;
  // Keychain-backed members export as the literal `{{otto:secret}}` placeholder
  // — a git-synced collection must never contain a resolved secret.
  const authVal = (v: unknown): string => (isSecretRef(v as never) ? '{{otto:secret}}' : String(v ?? ''));
  if (auth.type === 'bearer') request.auth = { type: 'bearer', bearer: [{ key: 'token', value: authVal(auth.token) }] };
  else if (auth.type === 'basic') request.auth = { type: 'basic', basic: [{ key: 'username', value: auth.username }, { key: 'password', value: authVal(auth.password) }] };
  else if (auth.type === 'api_key') {
    request.auth = {
      type: 'apikey',
      apikey: [
        { key: 'key', value: auth.key },
        { key: 'value', value: authVal(auth.value) },
        { key: 'in', value: auth.in },
      ],
    };
  } else if (auth.type === 'oauth2') {
    const fields: { key: string; value: string }[] = [
      { key: 'grant_type', value: auth.grant },
      { key: 'accessTokenUrl', value: auth.token_url },
      { key: 'clientId', value: auth.client_id },
      { key: 'tokenType', value: auth.token_type || 'Bearer' },
    ];
    if (auth.authorization_url) fields.push({ key: 'authUrl', value: auth.authorization_url });
    if (auth.scope) fields.push({ key: 'scope', value: auth.scope });
    if (auth.client_secret) fields.push({ key: 'clientSecret', value: authVal(auth.client_secret) });
    if (auth.access_token) fields.push({ key: 'accessToken', value: authVal(auth.access_token) });
    request.auth = { type: 'oauth2', oauth2: fields };
  } else if (auth.type === 'jwt') {
    request.auth = {
      type: 'jwt',
      jwt: [
        { key: 'algorithm', value: auth.algorithm },
        { key: 'secret', value: authVal(auth.signing_key) },
        { key: 'isSecretBase64Encoded', value: auth.key_encoding === 'base64-decoded' },
        { key: 'payload', value: auth.claims || '{}' },
        { key: 'headerPrefix', value: auth.prefix },
        { key: 'addTokenTo', value: 'header' },
        // Not Postman's: read back by Otto.
        { key: 'keyEncoding', value: auth.key_encoding },
        { key: 'subject', value: auth.subject },
        { key: 'expiresInMinutes', value: String(auth.expires_in_minutes) },
        { key: 'headerName', value: auth.header },
      ],
    };
  }

  const item: Record<string, unknown> = { name: r.name, request };

  // Durable extras → native Postman fields where the format has them.
  const extras = r.extras;
  if (extras) {
    if (extras.docs_md?.trim()) request.description = extras.docs_md;
    if (r.body_mode === 'graphql' && extras.graphql_variables?.trim()) {
      const gb = (request.body ?? { mode: 'graphql', graphql: {} }) as { graphql?: Record<string, unknown> };
      gb.graphql = { ...(gb.graphql ?? {}), variables: extras.graphql_variables };
      request.body = gb;
    }
    const events: unknown[] = [];
    const scripts = extras.scripts;
    if (scripts?.pre?.trim()) events.push({ listen: 'prerequest', script: pmScript(scripts.pre, scripts.pre_lang) });
    if (scripts?.post?.trim()) events.push({ listen: 'test', script: pmScript(scripts.post, scripts.post_lang) });
    if (events.length) item.event = events;
    if (extras.settings) {
      item.protocolProfileBehavior = {
        followRedirects: extras.settings.follow_redirects ?? true,
        strictSSL: extras.settings.tls_verify ?? true,
      };
      if (extras.settings.timeout_ms != null) item._otto = { settings: { timeout_ms: extras.settings.timeout_ms } };
    }
    if (scriptLang(scripts?.pre_lang) || scriptLang(scripts?.post_lang)) item._otto = { ...(item._otto as object | undefined), scripts };
    const leftOut = (r as ExportRequest).left_out;
    if (leftOut) item._otto = { ...(item._otto as object | undefined), scripts_left_out: leftOut };
    if (extras.transport === 'message') item._otto = { ...(item._otto as object | undefined), message: withoutHeaderSecrets(sanitizeMessage(extras.message)) };
  }
  // Postman can't port-forward: say how Otto sends it. Not read back, since the
  // cluster belongs to this Otto.
  if (r.k8s_route) item._otto = { ...(item._otto as object | undefined), sent_through: routeLabel(r.k8s_route) };
  return item;
}
