// Shared lazy singleton loader for `cm-ide-extensions.ts` so IDE cold-open can
// preload CodeMirror IDE extensions in parallel with fetching the active file,
// and `CodeEditor.svelte` consumes the already-resolved module synchronously on mount.

import type * as CmIdeMod from './cm-ide-extensions';

let cached: typeof CmIdeMod | null = null;
let inflight: Promise<typeof CmIdeMod> | null = null;

export function getLoadedIdeMod(): typeof CmIdeMod | null {
  return cached;
}

export function ensureIdeExtensionsMod(): Promise<typeof CmIdeMod> {
  if (cached) return Promise.resolve(cached);
  return (inflight ??= import('./cm-ide-extensions').then(
    (m) => {
      cached = m;
      return m;
    },
    (err) => {
      inflight = null;
      throw err;
    },
  ));
}
