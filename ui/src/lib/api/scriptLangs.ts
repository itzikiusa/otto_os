// The languages of a request's scripts (pure). JavaScript runs on the page;
// every other one is a program the daemon runs (docs/contracts/api.md).

import type { ApiRequestExtras, ScriptLang } from './types';
import { plural } from '../plural.ts';
import { safeJsonParseArray } from '../safeJson.ts';

/** One script with its language; `lang` is absent for JavaScript. */
export interface ScriptText { code: string; lang?: ScriptLang }

/** `editor` is the key of its colours (components/langForPath.ts). */
export const SCRIPT_LANGS: readonly { id: ScriptLang; label: string; editor: string; compiled?: true }[] = [
  { id: 'js', label: 'JavaScript', editor: 'js' },
  { id: 'python', label: 'Python', editor: 'py' },
  { id: 'shell', label: 'Shell', editor: 'sh' },
  { id: 'go', label: 'Go', editor: 'go', compiled: true },
  { id: 'java', label: 'Java', editor: 'java', compiled: true },
  { id: 'rust', label: 'Rust', editor: 'rs', compiled: true },
];
const entry = (lang: ScriptLang | undefined) => SCRIPT_LANGS.find((l) => l.id === (lang ?? 'js'));
/** A language this build doesn't know keeps its own name. */
export const langLabel = (lang: ScriptLang | undefined): string => entry(lang)?.label ?? String(lang);
export const langEditor = (lang: ScriptLang | undefined): string => entry(lang)?.editor ?? '';
export const isCompiled = (lang: ScriptLang | undefined): boolean => !!entry(lang)?.compiled;

/** A stored language as it is kept: undefined for JavaScript. An unknown one
 *  stays, so that it is refused when sent instead of read as JavaScript. */
export function scriptLang(raw: unknown): ScriptLang | undefined {
  return typeof raw === 'string' && raw !== '' && raw !== 'js' ? (raw as ScriptLang) : undefined;
}

/** `code` with its language, which is left away for JavaScript. */
export function scriptText(code: string, lang: unknown): ScriptText {
  const other = scriptLang(lang);
  return other ? { code, lang: other } : { code };
}

/** The stored form of the two scripts; undefined when both are empty. */
export function storedScripts(pre: ScriptText, post: ScriptText): ApiRequestExtras['scripts'] {
  const out: NonNullable<ApiRequestExtras['scripts']> = {};
  if (pre.code.trim()) { out.pre = pre.code; if (scriptLang(pre.lang)) out.pre_lang = pre.lang; }
  if (post.code.trim()) { out.post = post.code; if (scriptLang(post.lang)) out.post_lang = post.lang; }
  return Object.keys(out).length ? out : undefined;
}

/** What a script did to the variables, from all of them before and after. */
export function variableWrites(before: Record<string, string>, after: Record<string, string>): Record<string, string | null> {
  const out: Record<string, string | null> = {};
  const put = (key: string, value: string | null) => Object.defineProperty(out, key, { value, enumerable: true, configurable: true, writable: true });
  for (const [key, value] of Object.entries(after)) if (!Object.hasOwn(before, key) || before[key] !== value) put(key, value);
  for (const key of Object.keys(before)) if (!Object.hasOwn(after, key)) put(key, null);
  return out;
}

/** An error with the line of the person's own script it is about. */
export const atLine = (error: string, line: number | null | undefined): string => (line ? `line ${line}: ${error}` : error);

/** What an export says about scripts other tools can't run or that found no
 *  place in it; '' when all of them are in it as they are. */
export function exportNote(requests: readonly { extras?: ApiRequestExtras | null; left_out?: string[] }[]): string {
  const others = requests.filter((r) => scriptLang(r.extras?.scripts?.pre_lang) || scriptLang(r.extras?.scripts?.post_lang)).length;
  const out = requests.flatMap((r) => r.left_out ?? []);
  return [
    others ? `${plural(others, 'request')} with a script that isn’t JavaScript: only Otto runs it, Postman gets a note.` : '',
    out.length ? `Left out, since a request holds one script: ${[...new Set(out)].join(', ')}.` : '',
  ].filter(Boolean).join(' ');
}

const RECENT_KEY = 'otto_api_script_langs';
/** The languages with the last chosen ones first. */
export function langsByUse(recent: readonly string[]): typeof SCRIPT_LANGS {
  const at = (id: string) => { const i = recent.indexOf(id); return i < 0 ? recent.length : i; };
  return [...SCRIPT_LANGS].sort((a, b) => at(a.id) - at(b.id));
}
export function recentLangs(): string[] {
  try {
    return safeJsonParseArray<unknown>(localStorage.getItem(RECENT_KEY), []).filter((x): x is string => typeof x === 'string');
  } catch { return []; }
}
export function langChosen(lang: ScriptLang): void {
  try { localStorage.setItem(RECENT_KEY, JSON.stringify([lang, ...recentLangs().filter((x) => x !== lang)])); } catch { /* the order is a convenience */ }
}
