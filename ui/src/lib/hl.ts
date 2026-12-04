// Thin lazy façade for syntax highlighting. Both `highlight.js/lib/common` and
// the tokenization/alias/cache engine (`./hlEngine.ts`) stay out of entry and
// panel bundles until `ensureHljs()` runs; lines render escaped until it lands.
import { escapeHtml } from './html.ts';

export { escapeHtml };

/** Lines longer than this (e.g. minified bundles/JSON) are escaped without tokenizing. */
export const HL_LINE_MAX = 2_000;
/** Auto-detection only runs on outputs up to this size. */
export const AUTO_MAX_BYTES = 24 * 1024;
/** Blocks past this size are escaped, not tokenized. */
export const HL_BLOCK_MAX = 256 * 1024;
/** Per-line ceiling for whole-block tokenization of structured formats. */
export const HL_BLOCK_LINE_MAX = 16 * 1024;

type Engine = typeof import('./hlEngine.ts');

let engine: Engine | null = null;
let loading: Promise<void> | null = null;
const languageListeners = new Set<() => void>();

function notifyListeners(): void {
  for (const cb of languageListeners) cb();
}

/** Subscribe to notifications fired whenever an on-demand extra grammar
 *  finishes registering, so active code views can re-highlight. */
export function onHljsLanguageLoaded(cb: () => void): () => void {
  languageListeners.add(cb);
  return () => languageListeners.delete(cb);
}

/** Kick off the lazy highlighter load; clears on failure so a transient chunk
 *  error never permanently disables highlighting. */
export function ensureHljs(): Promise<void> {
  if (engine) return Promise.resolve();
  loading ??= import('./hlEngine.ts')
    .then((mod) => {
      engine = mod;
    })
    .catch((err) => {
      loading = null;
      throw err;
    });
  return loading;
}

/** Load and register one on-demand extra grammar if supported; resolves to
 *  `true` once registered and notifies listeners so views re-highlight. */
export async function ensureHljsLanguage(tag: string | null | undefined): Promise<boolean> {
  if (!tag) return false;
  await ensureHljs();
  return engine ? engine.ensureExtraLanguage(tag, notifyListeners) : false;
}

// Pure filename/extension → highlight.js language lookup kept in the façade so
// callers like PreviewBody resolve the language synchronously even before
// `ensureHljs()` finishes loading `hlEngine.ts`.
const EXT_MAP: Record<string, string> = {
  rs: 'rust', ts: 'typescript', tsx: 'typescript', js: 'javascript', jsx: 'javascript',
  svelte: 'xml', html: 'xml', vue: 'xml', css: 'css', scss: 'scss', json: 'json',
  md: 'markdown', py: 'python', go: 'go', java: 'java', kt: 'kotlin', swift: 'swift',
  c: 'c', h: 'c', cpp: 'cpp', hpp: 'cpp', cs: 'csharp', rb: 'ruby', php: 'php',
  sh: 'bash', bash: 'bash', zsh: 'bash', yml: 'yaml', yaml: 'yaml', toml: 'ini',
  sql: 'sql', xml: 'xml', mjs: 'javascript', cjs: 'javascript', mts: 'typescript',
  cts: 'typescript', jsonc: 'json', json5: 'json', jsonl: 'json', ndjson: 'json',
  htm: 'xml', svg: 'xml', plist: 'xml', less: 'less', mdx: 'markdown',
  markdown: 'markdown', pyi: 'python', kts: 'kotlin', cc: 'cpp', cxx: 'cpp', hh: 'cpp',
  m: 'objectivec', mm: 'objectivec', lua: 'lua', pl: 'perl', pm: 'perl', r: 'r',
  graphql: 'graphql', gql: 'graphql', ini: 'ini', cfg: 'ini', conf: 'ini',
  properties: 'properties', mk: 'makefile', diff: 'diff', patch: 'diff',
  fish: 'bash', env: 'bash', vb: 'vbnet', wat: 'wasm',
  dockerfile: 'dockerfile', proto: 'protobuf', groovy: 'groovy', gradle: 'gradle',
  nginx: 'nginx', ps1: 'powershell', psm1: 'powershell', psd1: 'powershell',
  cmake: 'cmake', nix: 'nix', ex: 'elixir', exs: 'elixir', scala: 'scala', sc: 'scala',
  dart: 'dart', http: 'http', bat: 'dos', cmd: 'dos', awk: 'awk',
  hbs: 'handlebars', handlebars: 'handlebars', tf: 'ini', tfvars: 'ini', hcl: 'ini',
};

const NAME_MAP: Record<string, string> = {
  makefile: 'makefile', gnumakefile: 'makefile', dockerfile: 'dockerfile',
  containerfile: 'dockerfile', jenkinsfile: 'groovy', 'cmakelists.txt': 'cmake',
  'nginx.conf': 'nginx', '.bashrc': 'bash', '.zshrc': 'bash', '.profile': 'bash',
  '.env': 'bash', 'cargo.lock': 'ini', '.gitconfig': 'ini', '.editorconfig': 'ini',
};

export function langFromPath(path: string): string | null {
  const name = (path.split('/').pop() ?? '').toLowerCase();
  const ext = name.includes('.') ? (name.split('.').pop() ?? '') : '';
  const lang = (Object.hasOwn(NAME_MAP, name) ? NAME_MAP[name] : undefined)
    ?? (Object.hasOwn(EXT_MAP, ext) ? EXT_MAP[ext] : undefined);
  if (!lang) return null;
  if (engine) {
    // Trigger on-demand load for extended grammars when the engine is ready.
    void engine.ensureExtraLanguage(lang, notifyListeners);
  }
  return lang;
}

export function autoLang(text: string): string | null {
  return engine ? engine.autoLang(text) : null;
}

export function highlightBlock(text: string, lang: string | null): string {
  return engine ? engine.highlightBlock(text, lang) : escapeHtml(text);
}

export function highlightLine(content: string, lang: string | null): string {
  return engine ? engine.highlightLine(content, lang) : escapeHtml(content);
}

export function peekHighlight(content: string, lang: string): string | undefined {
  return engine ? engine.peekHighlight(content, lang) : undefined;
}

export function canHighlight(lang: string | null): lang is string {
  return engine ? engine.canHighlight(lang) : false;
}

const TOKEN = /<span[^>]*>|<\/span>|\n|[^<\n]+/g;

/** Split highlighted HTML into self-contained per-line HTML. */
export function splitHighlighted(html: string): string[] {
  const lines: string[] = [];
  const open: string[] = [];
  let cur = '';
  for (const m of html.matchAll(TOKEN)) {
    const t = m[0];
    if (t === '\n') {
      lines.push(cur + '</span>'.repeat(open.length));
      cur = open.join('');
    } else if (t.startsWith('<span')) {
      open.push(t);
      cur += t;
    } else if (t === '</span>') {
      open.pop();
      cur += t;
    } else {
      cur += t;
    }
  }
  lines.push(cur + '</span>'.repeat(open.length));
  return lines;
}

export function highlightLines(text: string, lang: string | null): string[] {
  return engine ? engine.highlightLines(text, lang, notifyListeners) : text.split('\n').map(escapeHtml);
}

export function canonicalLang(tag: string | null | undefined): string | null {
  return engine ? engine.canonicalLang(tag, notifyListeners) : null;
}
