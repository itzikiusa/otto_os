// Presets of the API client: saved logins, header groups and scripts (pure; the
// daemon calls them saved parts). The links a request holds, what the request
// is with them, and what turning a link into the request's own does. The
// daemon follows the same rules (docs/contracts/api.md § Saved parts).

import type { ApiDraft } from '../stores/apiClient/model';
import type { ApiAuth, ApiKeyVal, ApiRequest, ApiSavedKind, ApiSavedLinks, ApiSavedPart, Id } from './types';
import { plural } from '../plural.ts';
import { langLabel, scriptLang, scriptText, storedScripts, type ScriptText } from './scriptLangs.ts';

/** The lists a request can point from; its one login is `links.auth`. */
export type SavedSlot = 'headers' | 'pre' | 'post';
export const slotKind = (slot: SavedSlot): ApiSavedKind => (slot === 'headers' ? 'headers' : 'script');

export type SavedParts = ReadonlyMap<Id, ApiSavedPart>;

export const GONE: Record<ApiSavedKind, string> = {
  auth: 'The login preset this request uses no longer exists. Choose another one in Auth.',
  headers: 'A headers preset this request uses no longer exists. Remove it in Headers.',
  script: 'A script preset this request uses no longer exists. Remove it in Scripts.',
};
export const needsKeyText = (name: string): string => `The preset “${name}” needs a key. Enter it in Auth or in Presets.`;
export const noTokenText = (name: string): string => `The preset “${name}” has no token yet. Get one in Auth or in Presets.`;
/** An OAuth login nobody got a token for yet. */
export const lacksToken = (part: ApiSavedPart): boolean => part.data.auth?.type === 'oauth2' && !part.needs_key && !part.data.auth.access_token;

/** Why a request can't be sent with its presets, and where that is put right. */
export class PresetProblem extends Error {
  readonly kind: ApiSavedKind;
  constructor(kind: ApiSavedKind, message: string) {
    super(message);
    this.kind = kind;
  }
}

/** `links` in one order and without empty lists; undefined when nothing is left. */
export function tidyLinks(links: ApiSavedLinks): ApiSavedLinks | undefined {
  const out: ApiSavedLinks = {
    ...(links.auth ? { auth: links.auth } : {}),
    ...(links.headers?.length ? { headers: links.headers } : {}),
    ...(links.pre?.length ? { pre: links.pre } : {}),
    ...(links.post?.length ? { post: links.post } : {}),
  };
  return Object.keys(out).length ? out : undefined;
}
export const withLogin = (links: ApiSavedLinks | undefined, auth: Id | null) => tidyLinks({ ...links, auth: auth ?? undefined });
export function addLink(links: ApiSavedLinks | undefined, slot: SavedSlot, id: Id): ApiSavedLinks | undefined {
  const ids = links?.[slot] ?? [];
  return tidyLinks({ ...links, [slot]: ids.includes(id) ? ids : [...ids, id] });
}
export function removeLink(links: ApiSavedLinks | undefined, slot: SavedSlot, id: Id): ApiSavedLinks | undefined {
  return tidyLinks({ ...links, [slot]: (links?.[slot] ?? []).filter((x) => x !== id) });
}
/** One place earlier (-1) or later (1); the same at an end. */
export function moveLink(links: ApiSavedLinks | undefined, slot: SavedSlot, id: Id, by: -1 | 1): ApiSavedLinks | undefined {
  const ids = [...(links?.[slot] ?? [])], at = ids.indexOf(id), to = at + by;
  if (at < 0 || to < 0 || to >= ids.length) return links;
  [ids[at], ids[to]] = [ids[to], ids[at]];
  return tidyLinks({ ...links, [slot]: ids });
}

type Row = Pick<ApiKeyVal, 'key' | 'value'> & { enabled?: boolean };
const counts = (row: Row): boolean => row.enabled !== false && row.key.trim() !== '';
const nameOf = (row: Row): string => row.key.trim().toLowerCase();

/** The rows of all layers as sent: a layer replaces the rows of the EARLIER
 *  ones that have one of its names. Two rows of one name in one layer both
 *  stay, and a row that is off counts nowhere. */
export function mergeHeaders<T extends Row>(layers: readonly (readonly T[])[]): T[] {
  let out: T[] = [];
  for (const layer of layers) {
    const live = layer.filter(counts), names = new Set(live.map(nameOf));
    out = [...out.filter((row) => !names.has(nameOf(row))), ...live];
  }
  return out;
}

/** One script of a request; `name` is null for the request's own. */
export interface ScriptStep extends ScriptText { name: string | null }

/** A request with everything it points at. */
export interface WholeRequest {
  /** Merged headers, the saved login's fields, all scripts as one text (for
   *  reading only: they run apart, as `pre` and `post`). */
  draft: ApiDraft;
  savedAuth?: Id;
  pre: ScriptStep[];
  post: ScriptStep[];
  /** The first reason it can't be sent. */
  problem?: PresetProblem;
}

/** `d` with its saved parts. gRPC and messages have no login and no scripts,
 *  streams no scripts. */
export function wholeRequest(d: ApiDraft, parts: SavedParts): WholeRequest {
  const links = d.saved;
  let problem: PresetProblem | undefined;
  const pick = (kind: ApiSavedKind, ids: readonly Id[] | undefined): ApiSavedPart[] =>
    (ids ?? []).flatMap((id) => {
      const part = parts.get(id);
      if (part?.kind === kind) return [part];
      problem ??= new PresetProblem(kind, GONE[kind]);
      return [];
    });
  const groups = pick('headers', links?.headers).map((p) => p.data.headers ?? []);
  const draft: ApiDraft = { ...d };
  if (groups.length && d.kind === 'message') {
    if (d.message) draft.message = { ...d.message, headers: mergeHeaders([...groups, d.message.headers]).map((row) => ({ ...row, enabled: true })) };
  } else if (groups.length) draft.headers = mergeHeaders([...groups, d.headers]);

  const own = (code = '', lang?: ScriptText['lang']): ScriptStep[] => (code.trim() ? [{ name: null, ...scriptText(code, lang) }] : []);
  const steps = (ids: readonly Id[] | undefined, mine: ScriptStep[]) =>
    [...pick('script', ids).map((p) => ({ name: p.name, ...scriptText(p.data.code ?? '', p.data.lang) })).filter((s) => s.code.trim()), ...mine];
  const runs = d.kind === 'http';
  const ownPre = own(d.pre_request_script, d.pre_lang), ownPost = own(d.post_response_script, d.post_lang);
  const pre = runs ? steps(links?.pre, ownPre) : ownPre, post = runs ? steps(links?.post, ownPost) : ownPost;
  draft.pre_request_script = pre.map((s) => s.code).join('\n');
  draft.post_response_script = post.map((s) => s.code).join('\n');
  draft.pre_lang = pre.find((s) => s.lang)?.lang;
  draft.post_lang = post.find((s) => s.lang)?.lang;

  let savedAuth: Id | undefined;
  if (links?.auth && d.kind !== 'grpc' && d.kind !== 'message') {
    const [login] = pick('auth', [links.auth]);
    if (login?.needs_key) problem ??= new PresetProblem('auth', needsKeyText(login.name));
    else if (login && lacksToken(login)) problem ??= new PresetProblem('auth', noTokenText(login.name));
    if (login) { savedAuth = login.id; draft.auth = login.data.auth ?? { type: 'none' }; }
  }
  return { draft, savedAuth, pre, post, problem };
}

/** A saved group as rows of the request's own: without the names a later group
 *  or the request itself has, so what is sent stays the same. */
export function headersCopy(group: readonly ApiKeyVal[], later: readonly (readonly ApiKeyVal[])[]): ApiKeyVal[] {
  const taken = new Set(later.flat().filter(counts).map(nameOf));
  return group.filter((row) => counts(row) && !taken.has(nameOf(row))).map((row) => ({ ...row }));
}

/** A saved script before the request's own code. As a function, so that a
 *  `return` in it doesn't skip the rest and its names stay its own. */
export function scriptCopy(name: string, code: string, own: string): string {
  if (!own.trim()) return code;
  return `// ${name.replace(/\s+/g, ' ').trim()}\n(function () {\n${code.trimEnd()}\n})();\n${own}`;
}

/** A preset's script and the request's own as ONE text; null when that can't be:
 *  two languages, or two programs. */
export function joinScripts(name: string, preset: ScriptText, own: ScriptText): ScriptText | null {
  if (!own.code.trim()) return scriptText(preset.code, preset.lang);
  if (!preset.code.trim()) return own;
  return scriptLang(preset.lang) || scriptLang(own.lang) ? null : { code: scriptCopy(name, preset.code, own.code) };
}

/** A request to export, and the scripts of presets that found no place in it. */
export type ExportRequest = ApiRequest & { left_out?: string[] };

/** The request as it is exported: other tools know no links. */
export function exportRequest(r: ApiRequest, parts: SavedParts): ExportRequest {
  const links = r.extras?.saved;
  if (!links) return r;
  const { saved: _, ...extras } = r.extras!;
  const of = (ids: readonly Id[] | undefined) => (ids ?? []).flatMap((id) => parts.get(id) ?? []);
  const left_out: string[] = [];
  // All as one text, or the request's own alone with the others named.
  const script = (ids: readonly Id[] | undefined, own: ScriptText): ScriptText => {
    const presets = of(ids);
    const all = presets.reduceRight<ScriptText | null>((code, p) => code && joinScripts(p.name, { code: p.data.code ?? '', lang: p.data.lang }, code), own);
    if (!all) left_out.push(...presets.map((p) => `${p.name} (${langLabel(p.data.lang)})`));
    return all ?? own;
  };
  const was = extras.scripts;
  const scripts = storedScripts(script(links.pre, { code: was?.pre ?? '', lang: was?.pre_lang }), script(links.post, { code: was?.post ?? '', lang: was?.post_lang }));
  const groups = of(links.headers).map((p) => p.data.headers ?? []);
  const auth: ApiAuth = links.auth ? (parts.get(links.auth)?.data.auth ?? { type: 'none' }) : r.auth;
  const message = extras.transport === 'message';
  if (message && groups.length) {
    const own = extras.message as { headers?: ApiKeyVal[] } | undefined;
    extras.message = { ...own, headers: mergeHeaders([...groups, own?.headers ?? []]) } as typeof extras.message;
  }
  return {
    ...r,
    headers: groups.length && !message ? mergeHeaders([...groups, r.headers]) : r.headers,
    auth,
    extras: { ...extras, ...(scripts ? { scripts } : {}) },
    ...(left_out.length ? { left_out } : {}),
  };
}

/** The rows of a request to save as a group. The Content-Type of the body stays
 *  with the request: it follows the Body type. */
export function groupRows(rows: readonly ApiKeyVal[], hasBody: boolean): { group: ApiKeyVal[]; keep: ApiKeyVal[] } {
  const stays = (row: ApiKeyVal) => row.key.trim() === '' || (hasBody && nameOf(row) === 'content-type');
  return { group: rows.filter((r) => !stays(r)).map((r) => ({ ...r })), keep: rows.filter(stays) };
}

export const usedText = (n: number): string => (n ? `used by ${plural(n, 'request')}` : 'not used yet');

/** The member a person enters once when an agent left it empty. */
export function keyMember(auth: ApiAuth): string | null {
  return { none: null, bearer: 'token', basic: 'password', api_key: 'value', jwt: 'signing_key', oauth2: 'client_secret' }[auth.type] ?? null;
}

/** One line about what a preset holds; a login is told by its type (the caller's word). */
export function partSummary(part: ApiSavedPart, typeLabel: (auth: ApiAuth) => string): string {
  if (part.kind === 'auth') return typeLabel(part.data.auth ?? { type: 'none' });
  if (part.kind === 'headers') {
    const names = (part.data.headers ?? []).filter((r) => r.key.trim()).map((r) => r.key.trim());
    return names.length ? names.join(', ') : 'No headers yet';
  }
  const line = (part.data.code ?? '').split('\n').map((l) => l.trim()).find(Boolean) ?? 'Empty';
  return scriptLang(part.data.lang) ? `${langLabel(part.data.lang)}: ${line}` : line;
}

/** The names of the requests a question is about, one a line. */
export function namesText(names: readonly string[], hidden = 0, max = 8): string {
  const shown = names.slice(0, max).map((n) => `• ${n}`), rest = names.length - shown.length;
  if (rest) shown.push(`• and ${rest} more`);
  if (hidden) shown.push(`• ${plural(hidden, 'request')} you can’t see`);
  return shown.join('\n');
}

export const sortParts = (list: readonly ApiSavedPart[], kind: ApiSavedKind): ApiSavedPart[] =>
  list.filter((p) => p.kind === kind).sort((a, b) => a.name.localeCompare(b.name));
