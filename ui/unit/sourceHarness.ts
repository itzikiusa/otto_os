// Execute production stores with deterministic transports. Rune identities are
// intentional: these tests exercise asynchronous ownership, not DOM reactivity.
import { existsSync, readFileSync, statSync } from 'node:fs';
import { Script } from 'node:vm';
import ts from 'typescript';
import { webcrypto } from 'node:crypto';
import { performance } from 'node:perf_hooks';

const compiledFileCache = new Map<string, Script>();
const CJS_COMPILER_OPTIONS: ts.CompilerOptions = {
  module: ts.ModuleKind.CommonJS,
  target: ts.ScriptTarget.ES2022,
};

/** Read, transpile (CommonJS/ES2022), and compile a TS file into a reusable
 *  `vm.Script`, cached by `(href, mtimeMs, size)` for the life of the process. */
export function transpileFileCached(path: URL): Script {
  const st = statSync(path);
  const key = `${path.href}:${st.mtimeMs}:${st.size}`;
  let script = compiledFileCache.get(key);
  if (!script) {
    const source = readFileSync(path, 'utf8');
    const compiled = ts.transpileModule(source, { compilerOptions: CJS_COMPILER_OPTIONS }).outputText;
    script = new Script(compiled, { filename: path.pathname });
    compiledFileCache.set(key, script);
  }
  return script;
}

export function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

const SRC = new URL('../src/', import.meta.url);

/** Opt-in relative-import resolution for {@link loadSource}. */
export interface LoadOptions {
  /** Resolve a RELATIVE import the `imports` map doesn't name: first by its
   *  `src/`-relative key without extension (`'lib/stores/database/tabs.svelte'`
   *  — one stub key that works from any importing file), else by loading the
   *  real file (`.ts`, `.svelte.ts`, `/index.ts`) with the same map, globals
   *  and options. Each file loads once per top-level call, so a module two
   *  files import is one shared instance (a split store's parts see one
   *  another). Off by default: the map stays an explicit, exhaustive list. */
  relative?: boolean;
}

/** `spec` imported from `from`: the existing file it names, or null. */
function resolveRelative(spec: string, from: URL): URL | null {
  const base = new URL(spec, from);
  for (const suffix of ['', '.ts', '.svelte.ts', '/index.ts']) {
    const u = new URL(base.href + suffix);
    if (/\.ts$/.test(u.pathname) && existsSync(u)) return u;
  }
  return null;
}

/** `src/`-relative key of a resolved file, without its `.ts` extension. */
function srcKey(file: URL): string | null {
  return file.href.startsWith(SRC.href) ? file.href.slice(SRC.href.length).replace(/\.ts$/, '') : null;
}

export function loadSource(
  path: URL,
  imports: Record<string, unknown>,
  globals: Record<string, unknown> = {},
  options: LoadOptions = {},
  cache: Map<string, Record<string, any>> = new Map(),
) {
  const cached = cache.get(path.href);
  if (cached) return cached;
  const script = transpileFileCached(path);
  const exports: Record<string, any> = {};
  // Registered before running, so an import cycle gets the partial exports
  // (CommonJS semantics) instead of recursing.
  if (options.relative) cache.set(path.href, exports);
  const storage = new Map<string, string>();
  const state = Object.assign((v: unknown) => v, { raw: (v: unknown) => v, snapshot: (v: unknown) => v });
  script.runInNewContext({
    exports,
    require: (name: string) => {
      // The transport now shares the guarded Web Storage helpers. Give its
      // reads and writes the same test document, including blocked-storage mocks.
      if (path.pathname.endsWith('/lib/api/client.ts') && name === '../storage' && !(name in imports)) {
        return loadSource(new URL('../src/lib/storage.ts', import.meta.url), {}, globals);
      }
      // Transport/router gained an opt-in dependency. Execute the real disabled
      // collector here so their existing behavior tests also cover its no-op path.
      if (!(name in imports) && (name === '../telemetry' || name === './telemetry')) {
        return loadSource(new URL('../src/lib/telemetry.ts', import.meta.url), {}, globals);
      }
      if (!(name in imports) && name === './runtimeThreadStatus') {
        return loadSource(new URL('../src/modules/threads/runtime/runtimeThreadStatus.ts', import.meta.url), imports, globals, options, cache);
      }
      if (!(name in imports) && name === './sessionStatus') {
        return loadSource(new URL('../src/modules/threads/runtime/sessionStatus.ts', import.meta.url), {}, globals);
      }
      if (!(name in imports) && name === './queuedDrafts') {
        return loadSource(new URL('../src/modules/threads/runtime/queuedDrafts.ts', import.meta.url), {}, globals);
      }
      if (path.pathname.endsWith('/runtime/runtimeThreads.svelte.ts') && !(name in imports) && name === './threadPrefs.svelte') {
        return loadSource(new URL('./threadPrefs.svelte.ts', path), imports, globals, { relative: true }, cache);
      }
      // What the window can do (lib/runtimeCapabilities.ts) is pure TS and
      // reads only the test's globals: download/link helpers run the real one.
      if (!(name in imports) && (name === './runtimeCapabilities' || name === './runtimeCapabilities.ts' || name === '../runtimeCapabilities' || name === '$lib/runtimeCapabilities')) {
        return loadSource(new URL('../src/lib/runtimeCapabilities.ts', import.meta.url), {}, globals);
      }
      // The shared stale-response guard (lib/latest.ts) is pure TS: stores
      // that adopt it run the REAL helper unless a test overrides it.
      if (!(name in imports) && (name === '../latest' || name === './latest' || name === '../../lib/latest')) {
        return loadSource(new URL('../src/lib/latest.ts', import.meta.url), {}, globals);
      }
      // Factory's words for the engine's names (lib/flowWords.ts) are pure TS.
      if (!(name in imports) && /\/lib\/flowWords(?:\.ts)?$/.test(name)) {
        return loadSource(new URL('../src/lib/flowWords.ts', import.meta.url), {}, globals);
      }
      // The API client's write-origin token (lib/api/origin.ts) is pure TS.
      if (!(name in imports) && name === './origin' && path.pathname.endsWith('/lib/api/client.ts')) {
        return loadSource(new URL('../src/lib/api/origin.ts', import.meta.url), {}, globals);
      }
      // The "needs you" raise/lower rules (lib/attention.ts) are pure TS too.
      if (!(name in imports) && name === '../attention') {
        return loadSource(new URL('../src/lib/attention.ts', import.meta.url), {}, globals);
      }
      // Execute the real bounded worker helper; transport lanes are unused here.
      if (!(name in imports) && name === '../poll') {
        return loadSource(new URL('../src/lib/poll.ts', import.meta.url), {
          './api/lane': { inLane() { throw new Error('Unexpected lane call'); }, tagSignal() {} },
        }, globals);
      }
      if (!(name in imports) && name === './productHelpers') {
        return loadSource(new URL('../src/lib/stores/productHelpers.ts', import.meta.url), {}, globals);
      }
      // Pure, dependency-free shared helpers (load-error copy, the HTML
      // escaper, the byte formatter, the git auto-fetch policy, Intl/RegExp/JSON/download helpers) run for real unless a test overrides them.
      const pure = /(?:^|\/)(daemonReads|loadError|html|metric-format|plural|gitAutoFetchConfig|gitChangeCount|gitNextStep|personalAgentBadges|providerRegistry|runtimeAgents|factoryRuns|quietRefresh|freshRestart|fileUri|goBuildTags|intlCache|safeJson|regexCache|downloadBlob|heldRow|quietRead|statusWords|workflowRunWords|webAddress)(?:\.ts)?$/.exec(name);
      if (!(name in imports) && pure) {
        return loadSource(new URL(`../src/lib/${pure[1]}.ts`, import.meta.url), {}, globals);
      }
      // A request's way into a cluster, the shape of a message and the languages of
      // scripts are pure TS.
      const shape = /(?:^|\/)(k8sRoute|messageShape|scriptLangs)(?:\.ts)?$/.exec(name);
      if (!(name in imports) && shape) {
        return loadSource(new URL(`../src/lib/api/${shape[1]}.ts`, import.meta.url), {}, globals, { relative: true });
      }
      if (!(name in imports) && options.relative && name.startsWith('.')) {
        const file = resolveRelative(name, path);
        const key = file && srcKey(file);
        if (key && key in imports) return imports[key];
        if (file) return loadSource(file, imports, globals, options, cache);
      }
      // The working structured threads (stores/runtimeWorking): none, unless a
      // test stubs or loads the store itself.
      if (!(name in imports) && /(?:^|\/)runtimeWorking\.svelte$/.test(name)) {
        return { runtimeWorking: { list: () => [], count: () => 0, row: () => undefined, applyEvent() {} } };
      }
      // Cross-client list sync (lib/resourceSync.ts) registers at module load:
      // a store under test gets an inert registration unless a test stubs it.
      if (!(name in imports) && /(?:^|\/)resourceSync(?:\.svelte)?$/.test(name)) {
        const inert = () => ({ stop() {}, resume() {} });
        return { syncResource: inert, useResourceSync: inert, cueMatches: () => false, LONG_HIDDEN_MS: 300_000 };
      }
      if (!(name in imports) && name === 'svelte') {
        return { untrack: <T>(fn: () => T) => fn(), tick: () => Promise.resolve() };
      }
      if (!(name in imports) && name === 'svelte/reactivity') {
        return { SvelteMap: Map, SvelteSet: Set, SvelteURLSearchParams: URLSearchParams };
      }
      if (!(name in imports)) throw new Error(`Missing fixture import: ${name}`);
      return imports[name];
    },
    $state: state,
    $derived: Object.assign((v: unknown) => v, { by: (fn: () => unknown) => fn() }),
    $effect: Object.assign(() => {}, { root: () => () => {} }),
    localStorage: {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
      removeItem: (key: string) => storage.delete(key),
    },
    URL, URLSearchParams, Response, Request, Headers, AbortController, DOMException,
    console, setTimeout, clearTimeout, setInterval, clearInterval, queueMicrotask,
    performance, crypto: webcrypto,
    ...globals,
  }, { timeout: 5000 });
  return exports;
}
