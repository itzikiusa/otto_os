// The API client store is a facade over parts in lib/stores/apiClient/
// (arch-6-03). Harnesses that run the store in a `node:vm` context load each
// part into the SAME sandbox (same `require` map, same rune shims), so the
// store's forwarded calls run the real part, not a stub.
import * as readIssue from '../src/lib/readIssue.ts';
import * as id from '../src/lib/id.ts';
import * as apiSecretShapes from '../src/lib/api/apiSecretShapes.ts';
import * as k8sRoute from '../src/lib/api/k8sRoute.ts';
import * as messageShape from '../src/lib/api/messageShape.ts';
import * as scriptLangs from '../src/lib/api/scriptLangs.ts';
import { transpileFileCached } from './sourceHarness.ts';

function createLiveStub() {
  let up = false;
  const connFns = new Set<(connected: boolean) => void>();
  const resyncFns = new Set<() => void>();
  return {
    connected: () => up,
    onConnection: (fn: (connected: boolean) => void) => { connFns.add(fn); return () => connFns.delete(fn); },
    onResync: (fn: () => void) => { resyncFns.add(fn); return () => resyncFns.delete(fn); },
    setConnected: (next: boolean) => { if (next === up) return; up = next; for (const fn of connFns) fn(up); },
    resync: () => { for (const fn of resyncFns) fn(); },
  };
}

/** Import specifier (without extension) → source file. `model` first: the
 *  other parts read its helpers. */
const PARTS = {
  model: '../src/lib/stores/apiClient/model.ts',
  revisions: '../src/lib/stores/apiClient/revisions.ts',
  'home.svelte': '../src/lib/stores/apiClient/home.svelte.ts',
  typedScripts: '../src/lib/stores/apiClient/typedScripts.ts',
  curl: '../src/lib/stores/apiClient/curl.ts',
  'savedAccess.svelte': '../src/lib/stores/apiClient/savedAccess.svelte.ts',
  tabLabels: '../src/lib/stores/apiClient/tabLabels.ts',
  'tabs.svelte': '../src/lib/stores/apiClient/tabs.svelte.ts',
  'cookies.svelte': '../src/lib/stores/apiClient/cookies.svelte.ts',
  'storage.svelte': '../src/lib/stores/apiClient/storage.svelte.ts',
  confirmSend: '../src/lib/stores/apiClient/confirmSend.ts',
  'execute.svelte': '../src/lib/stores/apiClient/execute.svelte.ts',
  saves: '../src/lib/stores/apiClient/saves.ts',
  'drafts.svelte': '../src/lib/stores/apiClient/drafts.svelte.ts',
  collectionsSync: '../src/lib/stores/apiClient/collectionsSync.ts',
  'automations.svelte': '../src/lib/stores/apiClient/automations.svelte.ts',
} as const;
type Part = keyof typeof PARTS;

export function apiClientParts(confirmProd: (o: Record<string, unknown>) => Promise<boolean> = async () => { throw new Error('unexpected confirmProd'); }) {
  const names = Object.keys(PARTS) as Part[];
  const exports = Object.fromEntries(names.map((k) => [k, {}])) as Record<Part, Record<string, any>>;
  const appLive = createLiveStub();
  return {
    appLive,
    /** strictRequire entries for the parts: the store imports them as
     *  `./apiClient/<k>`, the parts import each other as `./<k>`. */
    entries: [
      ...names.flatMap((k) => [[`/apiClient/${k}`, exports[k]], [`./${k}`, exports[k]]] as const),
      ['/id', id] as const,
      ['/api/apiSecretShapes', apiSecretShapes] as const,
      ['/api/k8sRoute', k8sRoute] as const,
      ['/api/messageShape', messageShape] as const,
      ['/api/scriptLangs', scriptLangs] as const,
      ['/confirmProd', { confirmProd }] as const,
      ['/readIssue', readIssue] as const,
      ['/live', { appLive }] as const,
    ],
    /** Run every part in `context`'s sandbox; call before running the store. */
    load(context: Record<string, unknown>): void {
      for (const k of names) {
        transpileFileCached(new URL(PARTS[k], import.meta.url)).runInNewContext({ ...context, exports: exports[k] });
      }
    },
  };
}
