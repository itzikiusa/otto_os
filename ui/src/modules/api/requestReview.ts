import type { ApiAuth, ApiKeyVal, GrpcMethod, GrpcService } from '../../lib/api/types';
import { DYNAMIC_VARS, fillKnownVars, varNames, type VarEnv } from '../../lib/api/apiVars.ts';

type Vars = Record<string, string>;
type PreviewRequest = {
  url: string; headers: ApiKeyVal[]; query: ApiKeyVal[]; body: string;
  body_mode: string; auth: ApiAuth; graphql_variables?: string;
};

// Only return the source and field names, never expanded header, auth or
// body values. Follow references up to the sender's three-pass limit.
export function variableSources(texts: string[], runtime: Vars, env: VarEnv | null) {
  let pending = varNames(...texts);
  const seen = new Set<string>();
  const result: { name: string; sources: string[] }[] = [];
  for (let pass = 0; pass < 3 && pending.length; pass++) {
    const next = new Set<string>();
    for (const name of pending) {
      if (seen.has(name)) continue;
      seen.add(name);
      const sources: string[] = [];
      const session = Object.hasOwn(runtime, name);
      const plain = env && Object.hasOwn(env.variables, name);
      if (session) sources.push('Session');
      if (plain) sources.push(env.name);
      if (env?.secret_keys.includes(name)) sources.push(`${env.name} · Keychain`);
      if (Object.hasOwn(DYNAMIC_VARS, name)) sources.push('Built-in');
      if (!sources.length) sources.push('Unset · sent literally');
      const nested = session ? runtime[name] : plain ? env.variables[name] : undefined;
      for (const child of varNames(nested)) next.add(child);
      result.push({ name, sources });
    }
    pending = [...next];
  }
  return result;
}

function origin(url: string, runtime: Vars, env: VarEnv | null): string {
  try {
    const parsed = new URL(fillKnownVars(url, runtime, env));
    if (parsed.hostname.includes('{') || parsed.origin === 'null') return 'Unresolved host';
    return parsed.origin;
  } catch { return 'Unresolved host'; }
}

export function compareEnvironment(d: PreviewRequest, runtime: Vars, from: VarEnv | null, to: VarEnv) {
  const changes: { field: string; variables: string[] }[] = [];
  function compare(field: string, ...texts: string[]) {
    const names = new Set([...variableSources(texts, runtime, from), ...variableSources(texts, runtime, to)].map(r => r.name));
    const variables = [...names].filter(name => {
      if (Object.hasOwn(runtime, name)) return false;
      if (from?.secret_keys.includes(name) || to.secret_keys.includes(name)) return true;
      return from?.variables[name] !== to.variables[name];
    });
    if (variables.length) changes.push({field,variables});
  }
  compare('URL', d.url);
  for (const [index, h] of d.headers.entries()) if (h.enabled !== false && h.key.trim()) compare(`Header ${index + 1} · ${h.key}`, h.key, h.value);
  for (const [index, q] of d.query.entries()) if (q.enabled !== false && (q.key.trim() || q.query_format)) compare(`Parameter ${index + 1}`, q.key,q.value);
  if (d.body_mode !== 'none') compare('Body', d.body);
  if (d.body_mode === 'graphql') compare('GraphQL variables', d.graphql_variables ?? '');
  const auth = d.auth;
  if (auth.type === 'oauth2') compare('Auth', typeof auth.access_token === 'string' ? auth.access_token : '');
  else compare('Auth', ...Object.values(auth).filter((v): v is string => typeof v === 'string'));
  return {from: origin(d.url, runtime, from), to: origin(d.url, runtime, to), changes};
}

export function authConflict(d: Pick<PreviewRequest, 'headers' | 'query' | 'auth'>, runtime: Vars, env: VarEnv | null): string {
  const auth = d.auth;
  const resolve = (key: string) => fillKnownVars(key.trim(), runtime, env);
  const keys = d.headers.filter(h => h.enabled !== false).map(h => resolve(h.key).toLowerCase());
  if (keys.filter(k => k === 'authorization').length > 1) return 'Multiple Authorization headers are enabled. Keep one credential.';
  if (auth.type === 'none') return '';
  if (auth.type === 'api_key') {
    const key = resolve(auth.key);
    if (!key) return '';
    if (auth.in === 'query') return d.query.some(r => r.enabled !== false && resolve(r.key) === key)
      ? 'The API key is also set in Params. Choose one source.' : '';
    if (keys.includes(key.toLowerCase())) return 'Auth replaces a header with the same API key name. Choose one source.';
  } else if (keys.includes('authorization')) return 'Auth and Headers both set Authorization. Choose one source before sending.';
  return '';
}

export function compareMethods(previous: GrpcService[], current: GrpcService[]) {
  const byPath = (services: GrpcService[]) => new Map(services.flatMap(s => s.methods.map(m => [m.full, m] as const)));
  const before = byPath(previous), after = byPath(current);
  const signature = (m: GrpcMethod) => `${m.client_streaming ? 'stream ' : ''}${m.input_type} → ${m.server_streaming ? 'stream ' : ''}${m.output_type}`;
  const differences: {path: string; change: string}[] = [];
  for (const [path, method] of before) {
    const next = after.get(path);
    if (!next) differences.push({ path, change: 'Removed' });
    else if (signature(method) !== signature(next)) differences.push({ path, change: `${signature(method)} → ${signature(next)}` });
    else if (method.input_schema !== next.input_schema) differences.push({ path, change: 'Request template changed' });
  }
  for (const path of after.keys()) if (!before.has(path)) differences.push({path, change: 'Added'});
  return differences;
}

type FileStamp = { key: string; filename: string; digest: string };
export function fileChanges(last: FileStamp[], current: FileStamp[]) {
  // Duplicate fields are legal. Compare each occurrence in send order.
  const previous = new Map<string, FileStamp[]>();
  for (const file of last) {
    const matches = previous.get(file.key) ?? [];
    matches.push(file);
    previous.set(file.key, matches);
  }
  const changes: string[] = [];
  for (const file of current) {
    const old = previous.get(file.key)?.shift();
    const label = file.filename || file.key;
    if (!old) changes.push(`Added ${label}`);
    else if (old.digest !== file.digest) changes.push(`Changed ${label}`);
    else if (old.filename !== file.filename) changes.push(`Renamed ${old.filename} to ${label}`);
  }
  for (const files of previous.values()) for (const file of files) changes.push(`Removed ${file.filename || file.key}`);
  return changes;
}
