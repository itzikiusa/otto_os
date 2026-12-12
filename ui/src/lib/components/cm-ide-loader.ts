// Shared lazy singleton loader for `cm-ide-extensions.ts` so IDE cold-open can
// preload CodeMirror IDE extensions in parallel with fetching the active file,
// and `CodeEditor.svelte` consumes the already-resolved module synchronously on mount.

import type * as CmIdeMod from './cm-ide-extensions';
import type * as CmIdeThemeType from './cm-ide-theme';
import type * as CmIdeHistType from './cm-ide-history';
import type * as CmEditorSmartType from './cm-editor-smart';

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

export let coreThemeMod: typeof CmIdeThemeType | null = null;
export let coreHistMod: typeof CmIdeHistType | null = null;
export let coreSmartMod: typeof CmEditorSmartType | null = null;
export const coreReadyListeners = new Set<() => void>();
export function registerIdeEditorCore(
  themeMod: typeof CmIdeThemeType,
  histMod?: typeof CmIdeHistType | null,
  smartMod?: typeof CmEditorSmartType | null,
): void {
  // The IDE requests these imports on every visit. A warm editor already
  // includes their theme and indentation in its first state.
  if (coreThemeMod === themeMod && (!histMod || coreHistMod === histMod) && (!smartMod || coreSmartMod === smartMod)) return;
  coreThemeMod = themeMod;
  if (histMod) coreHistMod = histMod;
  if (smartMod) coreSmartMod = smartMod;
  for (const fn of [...coreReadyListeners]) try { fn(); } catch { /* ignore */ }
}
