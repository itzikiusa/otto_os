// Initialise a real `.svelte` component under the REAL Svelte client runtime,
// without a DOM: the component's own script runs whole and in order — runes,
// `$effect.pre`, `$derived`, teardown — and only its markup and styles are
// left out. For what extracted functions (componentFunctions.ts) can't show: a
// declaration read before it exists, an effect that never fires, a check that
// was never registered.
//
// Every import is a stub that accepts any use, unless the test gives its own
// (`imports`) or asks for the real module (`real`). Both are keyed by the
// file's path under `src/` without `.ts` ('lib/heldRow.svelte').
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { compile, compileModule } from 'svelte/compiler';

const SRC = new URL('../src/', import.meta.url);
const SVELTE = new URL('../node_modules/svelte/src/', import.meta.url);
type Module = Record<string, any>;
const svelte = (await import(new URL('index-client.js', SVELTE).href)) as Module;
const client = (await import(new URL('internal/client/index.js', SVELTE).href)) as Module;
const RUNTIME: Record<string, Module> = {
  svelte,
  'svelte/internal/client': client,
  'svelte/reactivity': (await import(new URL('reactivity/index-client.js', SVELTE).href)) as Module,
};

/** Accepts any use: a call, a property, an await, an iteration (empty). */
export function anything(): any {
  const target = function () {};
  return new Proxy(target, {
    get: (_t, key) => {
      if (key === 'then') return undefined;
      if (key === Symbol.toPrimitive) return () => '';
      if (key === Symbol.iterator) return function* () {};
      return anything();
    },
    apply: () => anything(),
    construct: () => anything(),
  });
}

/** An object whose fields are Svelte state, standing in for a store. */
export function reactive<T extends object>(fields: T): T {
  const out = {} as T;
  for (const key of Object.keys(fields) as (keyof T)[]) {
    const cell = client.state(fields[key]);
    Object.defineProperty(out, key, {
      enumerable: true,
      get: () => client.get(cell),
      set: (v: unknown) => { client.set(cell, v); },
    });
  }
  return out;
}

export const flush = (): void => svelte.flushSync();
/** Let pending promises settle, then run the effects they caused. */
export async function settle(): Promise<void> {
  for (let i = 0; i < 5; i++) { await new Promise((r) => setTimeout(r, 0)); flush(); }
}

function toCommonJs(js: string): string {
  return ts.transpileModule(js, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
}

function resolve(spec: string, from: URL): { key: string; file: URL | null } {
  const base = new URL(spec, from);
  const file = ['', '.ts', '/index.ts'].map((s) => new URL(base.href + s)).find((f) => /\.(ts|svelte)$/.test(f.pathname) && existsSync(f)) ?? null;
  const path = (file ?? base).href;
  return { key: path.startsWith(SRC.href) ? path.slice(SRC.href.length).replace(/\.ts$/, '') : spec, file };
}

export interface InitOptions {
  /** Stand-ins, by path under `src/` without `.ts` (or by package name). */
  imports?: Record<string, unknown>;
  /** Modules to run for real, by the same key. */
  real?: string[];
  props?: Record<string, unknown>;
  /** Browser globals the script reaches for (there is no DOM). */
  globals?: Record<string, unknown>;
  /** Names declared in the component's script the test reads, sets or calls. */
  expose?: string[];
}

export interface Initialised {
  /** Live access to the `expose`d names. */
  c: Record<string, any>;
  destroy(): void;
}

function runner(opts: InitOptions) {
  const loaded = new Map<string, Module>();
  const run = (code: string, from: URL, extra: Record<string, unknown> = {}): Module => {
    const exports: Module = {};
    const require = (spec: string): unknown => {
      if (spec in RUNTIME) return RUNTIME[spec];
      if (spec.startsWith('svelte/internal/')) return {};
      if (spec in extra) return extra[spec];
      if (!spec.startsWith('.')) return opts.imports?.[spec] ?? anything();
      const { key, file } = resolve(spec, from);
      if (opts.imports && key in opts.imports) return opts.imports[key];
      if (file && opts.real?.includes(key)) return load(file);
      return anything();
    };
    const globals = opts.globals ?? {};
    new Function('exports', 'require', ...Object.keys(globals), code)(exports, require, ...Object.values(globals));
    return exports;
  };
  /** A real `.ts` or `.svelte.ts` module. */
  const load = (file: URL): Module => {
    const known = loaded.get(file.href);
    if (known) return known;
    let js = ts.transpileModule(readFileSync(file, 'utf8'), { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } }).outputText;
    if (file.pathname.endsWith('.svelte.ts')) js = compileModule(js, { filename: fileURLToPath(file).replace(/\.ts$/, '.js'), generate: 'client', dev: false }).js.code;
    const mod = run(toCommonJs(js), file);
    loaded.set(file.href, mod);
    return mod;
  };
  return { run, load };
}

/** Load a rune module with the same import rules (no component around it). */
export function loadRunes<T = Module>(key: string, opts: InitOptions = {}): T {
  return runner(opts).load(new URL(`${key}.ts`, SRC)) as T;
}

/** Run `body` as a component's init would, with its lifecycle. */
export function inComponent(body: () => void): () => void {
  const stop = client.effect_root(() => { client.push({}, true); body(); client.pop(); }) as () => void;
  flush();
  return stop;
}

/** Run a component's script. Throws what its init throws. */
export function initComponent(key: string, opts: InitOptions = {}): Initialised {
  const file = new URL(key, SRC);
  const text = readFileSync(file, 'utf8');
  const scripts = [...text.matchAll(/<script\b[^>]*>[\s\S]*?<\/script>/g)].map((m) => m[0]);
  const c: Record<string, any> = {};
  const probe = (opts.expose ?? []).map((n) => `get ${n}() { return ${n}; }`);
  const settable = (opts.expose ?? []).filter((n) => new RegExp(`\\blet ${n}\\b`).test(text));
  const setters = settable.map((n) => `set ${n}(v) { ${n} = v; }`);
  const source = scripts
    .map((s) => (/^<script[^>]*\bmodule\b/.test(s) ? s : s.replace(/<\/script>$/, () => `\nimport { expose as __expose } from 'test:expose';\n__expose({ ${[...probe, ...setters].join(', ')} });\n</script>`)))
    .join('\n');
  const compiled = compile(source, { filename: fileURLToPath(file), generate: 'client', dev: false }).js.code;
  const expose = (o: object): void => { Object.defineProperties(c, Object.getOwnPropertyDescriptors(o)); };
  const mod = runner(opts).run(toCommonJs(compiled), file, { 'test:expose': { expose } });
  const stop = client.effect_root(() => { mod.default(null, opts.props ?? {}); }) as () => void;
  flush();
  return { c, destroy: () => { stop(); flush(); } };
}
