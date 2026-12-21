// Import API collections from Postman (v2.1), OpenAPI 3, and HAR into Otto's
// collection/request model. All parsing is client-side.

import type { ApiAuth, ApiBodyMode, ApiKeyVal, ApiCollection, ApiRequest, ApiRequestExtras } from './types';
import { composeDisplayUrl, syncUrlToParams } from './urlParams.ts';
import { isSecretRef } from './types';
import { sensitiveKey } from './apiSecretShapes';
import { safeJsonParseResult } from '../safeJson.ts';

export interface ImportedRequest {
  sourceId?: string;
  folderIds?: string[];
  notes?: string[];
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
  sourceId?: string;
  warnings?: string[];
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

export function isImportedEnvironment(d: ImportedDoc): d is ImportedEnvironment {
  return d.format === 'postman-env';
}

const kv = (key: string, value: string): ApiKeyVal => ({ key, value, enabled: true });

export function detectAndParse(input: string | Record<string, unknown>, filename: string): ImportedDoc {
  let json: Record<string, unknown>;
  if (typeof input === 'string') {
    const parsed = safeJsonParseResult(input);
    if (!parsed.ok) {
      const message = String(parsed.error);
      const location = /line \d+ column \d+|position \d+/i.exec(message)?.[0] ?? 'the document root';
      throw new Error('Invalid JSON at ' + location + '. Check quotes, commas and brackets.');
    }
    json = objectAt(parsed.value, 'the document root');
  } else if (input && typeof input === 'object' && !Array.isArray(input)) {
    json = input;
  } else {
    throw new Error('File is not valid JSON');
  }
  if (json.info && Array.isArray(json.item)) return parsePostman(json);
  if (json.openapi || json.swagger) return parseOpenApi(json);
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
  const info = objectAt(doc.info, 'info');
  const requests: ImportedRequest[] = [];
  const warnings = new Set<string>();
  const scope = (node: Obj, parent: Obj[]): Obj[] => {
    if (Array.isArray(node.variable) && node.variable.length) {
      warnings.add('Collection and folder defaults are skipped. Set these variables in the environment before sending.');
    }
    if (Array.isArray(node.event)) {
      for (const event of node.event) {
        if (event.disabled) warnings.add('Disabled scripts are skipped.');
        else if (!['test', 'prerequest'].includes(event.listen) || !event.script?.exec) warnings.add('Unsupported events and external scripts are skipped.');
        else warnings.add('Review imported scripts before sending. Inherited scripts are copied into each request and use Otto’s script runtime.');
      }
    }
    return [...parent, node];
  };
  const walk = (items: unknown[], path: string[], parents: Obj[], folderIds: string[]): void => {
    for (const raw of items) {
      const item = objectAt(raw, 'item');
      if (Array.isArray(item.item)) {
        if (!item.item.length) warnings.add('Empty folders are skipped.');
        walk(item.item, [...path, String(item.name ?? 'Folder')], scope(item, parents), [...folderIds, String(item.id ?? '')]);
      } else if (item.request) {
        const scopes = scope(item, parents);
        const req = typeof item.request === 'string' ? { url: item.request } : objectAt(item.request, 'item.request');
        const inherited = parents.map(p => p.auth as Obj | undefined).filter(a => a?.type && a.type !== 'inherit').at(-1);
        const own = req.auth as Obj | undefined;
        const override = own?.type && own.type !== 'inherit';
        const auth = override ? own : inherited;
        const events = scopes.flatMap(s => Array.isArray(s.event) ? s.event.filter(e => !e.disabled) : []);
        const parsed = pmRequest({ ...item, event: events, request: { ...req, auth } }, path);
        const notes: string[] = [];
        if (inherited && override) {
          const auth_override = { collection: String(inherited.type), request: String(own.type) };
          parsed.extras = { ...(parsed.extras ?? { v: 1 }), auth_override };
          notes.push(`Request authentication (${own.type}) overrides ${inherited.type}.`);
        } else if (inherited) notes.push('Inherited authentication copied into request.');
        if (auth?.type && parsed.auth.type === 'none' && auth.type !== 'noauth') notes.push(`Unsupported authentication (${auth.type}) skipped.`);
        if (parsed.auth.type !== 'none' && parsed.headers.some(h => h.enabled !== false && /^authorization$/i.test(h.key))) {
          notes.push('Authorization header and authentication both set. Choose one before sending.');
        }
        if (parsed.body_mode === 'multipart' && parsed.body.includes('"missing_content":true')) notes.push('Reattach files before sending.');
        if (req.body && parsed.body_mode === 'none') notes.push('Unsupported body format skipped.');
        for (const code of Object.values(parsed.extras?.scripts ?? {})) {
          for (const match of String(code).matchAll(/\bpm\.(sendRequest|collectionVariables|execution|cookies|vault|visualizer|iterationData)\b/g)) {
            notes.push('Review the script. Otto does not support pm.' + match[1] + '.');
          }
        }
        if (Array.isArray(item.response) && item.response.length) notes.push('Saved responses skipped.');
        if (!parsed.url) throw new Error(`Missing request URL at ${[...path, parsed.name].join(' / ')}.`);
        const variables = new Set<string>();
        const overrides = new Set<string>();
        for (const s of scopes) if (Array.isArray(s.variable)) {
          for (const v of s.variable) if (v.key && !v.disabled) {
            if (variables.has(v.key)) overrides.add(String(v.key));
            variables.add(String(v.key));
          }
        }
        for (const key of overrides) {
          notes.push(`Override for {{${key}}} skipped.`);
          variables.delete(key);
        }
        if (variables.size) notes.push(`Skipped defaults for ${[...variables].map(k => `{{${k}}}`).join(', ')}.`);
        requests.push({ ...parsed, notes, sourceId: item.id ? String(item.id) : undefined, folderIds });
      } else warnings.add('Items without requests were skipped.');
    }
  };
  walk(doc.item as unknown[], [], scope(doc, []), []);
  return {
    name: String(info.name ?? 'Imported Collection'), format: 'postman', requests, warnings: [...warnings],
    sourceId: info._postman_id ? String(info._postman_id) : undefined,
  };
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
    const parts = u as { protocol?: string; host?: string[] | string; path?: string[] | string; port?: string };
    const host = Array.isArray(parts.host) ? parts.host.join('.') : parts.host;
    const pathname = Array.isArray(parts.path) ? parts.path.join('/') : parts.path;
    url = u.raw || (host ? (parts.protocol ? parts.protocol + '://' : '') + host + (parts.port ? ':' + parts.port : '') + (pathname ? '/' + pathname : '') : '');
    for (const q of u.query ?? []) query.push({ key: q.key ?? '', value: q.value ?? '', enabled: !q.disabled });
  }
  // Postman often duplicates the query. Keep its structured values when
  // they disagree, but recover exact spelling for matching enabled rows.
  if (url.includes('?')) {
    const parsed = syncUrlToParams(url, query);
    url = parsed.baseUrl;
    if (!query.length) {
      for (const row of parsed.query) query.push(row);
    } else if (query.length === parsed.query.length) {
      for (const [i, row] of parsed.query.entries()) {
        if (row.key === query[i].key && row.value === query[i].value) query[i] = row;
      }
    }
  }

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

  return {
    folderPath: path,
    name: String(item.name ?? `${method} ${url}`),
    method, url, headers, query, body_mode, body,
    auth: pmAuth(req.auth),
    extras: pmExtras(item, req, b),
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
    if (ev.listen === 'prerequest') { extras.scripts.pre = [extras.scripts.pre, code].filter(Boolean).join('\n;\n'); any = true; }
    else if (ev.listen === 'test') { extras.scripts.post = [extras.scripts.post, code].filter(Boolean).join('\n;\n'); any = true; }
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
  return any ? extras : null;
}

function pmAuth(auth: unknown): ApiAuth {
  const a = auth as {
    type?: string;
    bearer?: { key?: string; value?: string }[];
    basic?: { key?: string; value?: string }[];
    apikey?: { key?: string; value?: string }[];
    oauth2?: { key?: string; value?: string }[];
  } | undefined;
  if (!a?.type) return { type: 'none' };
  const field = (list: { key?: string; value?: string }[] | undefined, k: string) =>
    String((list ?? []).find((x) => x.key === k)?.value ?? '');
  if (a.type === 'bearer') {
    const token = field(a.bearer, 'token') || a.bearer?.[0]?.value || '';
    return { type: 'bearer', token: String(token) };
  }
  if (a.type === 'basic') {
    return { type: 'basic', username: field(a.basic, 'username'), password: field(a.basic, 'password') };
  }
  if (a.type === 'apikey') {
    const loc = field(a.apikey, 'in').toLowerCase() === 'query' ? 'query' : 'header';
    return { type: 'api_key', in: loc, key: field(a.apikey, 'key'), value: field(a.apikey, 'value') };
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

// Both syntaxes feed one converter. Restrict YAML to data, with no aliases,
// custom tags, merge keys, or multiple documents. Never echo source snippets.
export async function parseImportFile(text: string, filename: string): Promise<ImportedDoc> {
  if (!/\.ya?ml$/i.test(filename)) {
    try { return detectAndParse(text.replace(/^\uFEFF/, ''), filename); }
    catch (error) {
      if (!(error instanceof Error) || !error.message.startsWith('Invalid JSON at the document root')) throw error;
      // WebKit may omit offsets. Locate the first invalid token without
      // displaying an excerpt of the user's file in a diagnostic.
      const { parser } = await import('@lezer/json');
      const cursor = parser.parse(text).cursor();
      do { if (cursor.type.isError) break; } while (cursor.next());
      const lines = text.slice(0, cursor.from).split(/\r\n?|\n/);
      throw new Error('Invalid JSON at line ' + lines.length + ', column ' + (lines[lines.length - 1].length + 1) + '.');
    }
  }
  const { parseDocument } = await import('yaml');
  const doc = parseDocument(text, { schema: 'core', resolveKnownTags: false, stringKeys: true, merge: false });
  const issue = doc.errors[0] ?? doc.warnings[0];
  if (issue) {
    const pos = issue.linePos?.[0];
    throw new Error(`Invalid YAML at line ${pos?.line ?? 1}, column ${pos?.col ?? 1}. Check indentation, keys and tags.`);
  }
  let value;
  try { value = doc.toJS({ maxAliasCount: 0 }); }
  catch { throw new Error('Use plain YAML values without aliases. Check the first “*” reference.'); }
  if (!value || typeof value !== 'object' || !(value.openapi || value.swagger)) {
    throw new Error('Expected an OpenAPI or Swagger version at the document root.');
  }
  return detectAndParse(value, filename);
}

type Obj = Record<string, unknown>;
function objectAt(value: unknown, at: string): Obj {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error(`Expected an object at ${at}.`);
  return value as Obj;
}

function parseOpenApi(doc: Obj): ImportedCollection {
  const version = String(doc.openapi ?? doc.swagger);
  if (doc.openapi ? !/^3\.\d+(?:\.\d+)?$/.test(version) : version !== '2.0' && version !== '2') {
    throw new Error('Expected OpenAPI 3 or Swagger 2 at the document root.');
  }
  const info = objectAt(doc.info ?? {}, 'info');
  const paths = objectAt(doc.paths, 'paths');
  const requests: ImportedRequest[] = [];
  const warnings = new Set<string>();
  // JSON Pointer only. Bound both the link chain and total sample expansion
  // (a small graph of local references can describe an enormous tree).
  let budget = 50_000;
  let remaining = 16 * 1024 * 1024;
  function jsonSample(value: unknown, at: string): string {
    const text = JSON.stringify(value, (_key, child) => {
      remaining -= typeof child === 'string' ? child.length + 2 : 1;
      if (remaining < 0) throw new Error('Sample bodies are too large at ' + at + '.');
      return child;
    }, 2);
    return text;
  }
  function resolve(raw: unknown, at: string): Obj {
    let value = objectAt(raw, at);
    for (let i = 0; value.$ref !== undefined; i++) {
      const ref = value.$ref;
      if (typeof ref !== 'string' || !ref.startsWith('#/')) throw new Error(`Only local references are supported at ${at}.$ref.`);
      if (i >= 32) throw new Error(`Circular or too many references at ${at}.$ref.`);
      let current: unknown = doc;
      for (const part of ref.slice(2).split('/')) {
        let key: string;
        try { key = decodeURIComponent(part).replace(/~1/g, '/').replace(/~0/g, '~'); }
        catch { throw new Error(`Invalid reference at ${at}.$ref.`); }
        if (!current || typeof current !== 'object' || !Object.hasOwn(current, key)) {
          throw new Error(`Missing reference at ${at}.$ref.`);
        }
        current = (current as Obj)[key];
      }
      value = objectAt(current, at + '.$ref');
    }
    return value;
  }
  function sample(raw: unknown, at: string, ancestors: Obj[] = []): unknown {
    if (--budget < 0 || ancestors.length > 48) throw new Error(`Schema is too large at ${at}.`);
    const schema = resolve(raw, at);
    if (ancestors.includes(schema)) return undefined;
    const parents = [...ancestors, schema];
    for (const key of ['example', 'default']) if (Object.hasOwn(schema, key)) return schema[key];
    if (Array.isArray(schema.examples) && schema.examples.length) return schema.examples[0];
    if (Array.isArray(schema.enum) && schema.enum.length) return schema.enum[0];
    if (schema.items) return [sample(schema.items, at + '.items', parents)];
    if (schema.properties || schema.type === 'object' || schema.allOf) {
      const result: Obj = Object.create(null);
      if (Array.isArray(schema.allOf)) for (const sub of schema.allOf) Object.assign(result, sample(sub, at + '.allOf', parents));
      for (const [key, child] of Object.entries(objectAt(schema.properties ?? {}, at + '.properties'))) {
        const sub = resolve(child, at + '.properties.' + key);
        if (!sub.readOnly) result[key] = sample(sub, at + '.properties.' + key, parents);
      }
      return result;
    }
    return schema.type === 'boolean' ? false : ['integer', 'number'].includes(String(schema.type)) ? 0 : '';
  }
  function server(scope: Obj, at: string): string | undefined {
    if (!scope.servers) return;
    if (!Array.isArray(scope.servers)) throw new Error(`Expected a list at ${at}.servers.`);
    if (scope.servers.length && typeof scope.servers[0]?.url !== 'string') {
      throw new Error('Expected a URL at ' + at + '.servers[0].url.');
    }
    if (scope.servers.length > 1) warnings.add('Only the first server is imported.');
    return scope.servers[0]?.url;
  }
  const base = server(doc, 'root') ?? (doc.host ? `${Array.isArray(doc.schemes) ? doc.schemes[0] : 'https'}://${doc.host}` : '') + String(doc.basePath ?? '');
  for (const [path, rawOps] of Object.entries(paths)) {
    if (path.startsWith('x-')) continue;
    if (!path.startsWith('/')) throw new Error(`Expected a leading slash at paths.${path}.`);
    const ops = resolve(rawOps, 'paths.' + path);
    for (const m of ['get', 'post', 'put', 'patch', 'delete', 'head', 'options']) {
      if (!Object.hasOwn(ops, m)) continue;
      const at = `paths.${path}.${m}`;
      const op = resolve(ops[m], at);
      const host = server(op, at) ?? server(ops, 'paths.' + path) ?? base;
      if (typeof host !== 'string') throw new Error(`Expected a URL at ${at}.servers[0].url.`);
      const headers: ApiKeyVal[] = [], query: ApiKeyVal[] = [];
      const params = new Map<string, Obj>();
      for (const scope of [ops, op]) {
        if (scope.parameters === undefined) continue;
        if (!Array.isArray(scope.parameters)) throw new Error(`Expected a list at ${at}.parameters.`);
        for (const [i, raw] of scope.parameters.entries()) {
          const p = resolve(raw, `${at}.parameters[${i}]`);
          if (!p.name || !p.in) throw new Error(`Missing name or location at ${at}.parameters[${i}].`);
          params.set(JSON.stringify([p.in, p.name]), p);
        }
      }
      let body = '';
      for (const p of params.values()) {
        if (p.in === 'body') body = jsonSample(sample(p.schema, at + '.parameters.body.schema'), at);
        else if (p.in === 'query' || p.in === 'header') {
          const value = p.example ?? p.default ?? (p.schema ? sample(p.schema, at + '.parameters.schema') : '');
          (p.in === 'header' ? headers : query).push(kv(String(p.name), String(value)));
        } else if (p.in === 'path') warnings.add('Replace path placeholders before sending.');
        else warnings.add('Cookie and form parameters are skipped.');
      }
      if (op.requestBody !== undefined) {
        const content = objectAt(resolve(op.requestBody, at + '.requestBody').content, at + '.requestBody.content');
        const mime = Object.keys(content).find(t => /(?:\/|\+)json$/i.test(t));
        if (mime) {
          const media = objectAt(content[mime], at + '.requestBody.content.' + mime);
          const ex = Object.values(objectAt(media.examples ?? {}, at + '.examples'))[0];
          const value = media.example !== undefined ? media.example : ex ? resolve(ex, at + '.examples').value
            : sample(media.schema ?? { type: 'object' }, at + '.requestBody.schema');
          if (value === undefined) throw new Error(`Missing example value at ${at}.requestBody.examples.`);
          body = jsonSample(value, at);
          headers.push(kv('Content-Type', mime));
        } else warnings.add('Only JSON request bodies are imported.');
      }
      if (op.security ?? doc.security) warnings.add('Configure OpenAPI authentication after import.');
      const tag = Array.isArray(op.tags) ? op.tags[0] : null;
      requests.push({
        folderPath: tag ? [String(tag)] : [],
        name: String(op.summary ?? op.operationId ?? `${m.toUpperCase()} ${path}`),
        method: m.toUpperCase(), url: host.replace(/\/$/, '') + path,
        headers, query, body_mode: body ? 'json' : 'none', body, auth: { type: 'none' },
      });
    }
  }
  if (!requests.length) throw new Error('No supported operations found at paths. Check the method names.');
  return { name: String(info.title ?? 'OpenAPI Import'), format: 'openapi', requests, warnings: [...warnings] };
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
      id: c.id,
      name: c.name,
      item: buildItems(c.id),
    }));
    const reqs = (reqsByCol.get(parentId) ?? []).map((r) => pmItem(r));
    return [...folders, ...reqs];
  };
  return {
    info: {
      _postman_id: rootId,
      name: root?.name ?? 'Collection',
      schema: 'https://schema.getpostman.com/json/collection/v2.1.0/collection.json',
    },
    item: buildItems(rootId),
  };
}

function pmItem(r: ApiRequest): Record<string, unknown> {
  // Do not put literal credentials or their original encoded query spelling
  // in files that may be committed. Keep standalone variable references.
  const exportRow = (row: ApiKeyVal): ApiKeyVal =>
    sensitiveKey(row.key.trim()) && row.value && !/^(?:Bearer\s+)?\{\{[^{}]+\}\}$/i.test(row.value)
      ? { key: row.key, value: '***', enabled: false } : row;
  const encode = (row: ApiKeyVal) => ({ key: row.key, value: row.value, disabled: row.enabled === false });
  const header = r.headers.map(exportRow).map(encode);
  const rows = r.query.map(exportRow);
  const query = rows.map(encode);
  const rawUrl = composeDisplayUrl(r.url, rows);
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
  }

  const item: Record<string, unknown> = { id: r.id, name: r.name, request };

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
    if (extras.scripts?.pre?.trim()) events.push({ listen: 'prerequest', script: { type: 'text/javascript', exec: extras.scripts.pre.split('\n') } });
    if (extras.scripts?.post?.trim()) events.push({ listen: 'test', script: { type: 'text/javascript', exec: extras.scripts.post.split('\n') } });
    if (events.length) item.event = events;
    if (extras.settings) {
      item.protocolProfileBehavior = {
        followRedirects: extras.settings.follow_redirects ?? true,
        strictSSL: extras.settings.tls_verify ?? true,
      };
      if (extras.settings.timeout_ms != null) item._otto = { settings: { timeout_ms: extras.settings.timeout_ms } };
    }
  }
  return item;
}
