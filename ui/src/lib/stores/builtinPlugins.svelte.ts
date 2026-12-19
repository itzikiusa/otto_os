// Activation is a device preference, separate from sidebar hiding and from
// daemon policy. Disabling a page never deletes data or stops background jobs.
import { SvelteMap } from 'svelte/reactivity';
import { BUILTIN_PAGES, OPTIONAL_PLUGINS, setBuiltinPreferenceReader } from '../sidebar';
import { lsGet, lsSet } from '../storage';

const prefix = 'otto.builtin.';
const enabled = new SvelteMap<string, boolean>();
const deferred = new Set<string>();
let showing = '';

function refresh(id: string, fallback: boolean): void {
  const stored = lsGet(prefix + id);
  const next = stored === '1' ? true : stored === '0' ? false : fallback;
  // A settings change in another window must not unmount a live editor.
  // The router runs the page's normal leave guards before the next screen.
  if (!next && showing === id && enabled.get(id)) {
    deferred.add(id);
    return;
  }
  deferred.delete(id);
  enabled.set(id, next);
}

export function trackActivePlugin(route: string): void {
  showing = BUILTIN_PAGES.get(route)?.owner?.id ?? '';
  for (const id of deferred) {
    if (id === showing) continue;
    deferred.delete(id);
    enabled.set(id, false);
  }
}

/** Called before mounting either the shell or a standalone window. */
export function installBuiltinPlugins(): void {
  for (const { id, optional } of OPTIONAL_PLUGINS) refresh(id, optional!.defaultEnabled);
  setBuiltinPreferenceReader((id) => enabled.get(id));
  window.addEventListener('storage', (event) => {
    for (const { id, optional } of OPTIONAL_PLUGINS) {
      if (event.key === null || event.key === prefix + id) refresh(id, optional!.defaultEnabled);
    }
  });
}

/** Always usable in this window, even if storage is blocked. Returns whether
 *  the choice will also survive a reload. */
export function setBuiltinEnabled(id: string, on: boolean): boolean {
  if (!OPTIONAL_PLUGINS.some((plugin) => plugin.id === id)) return false;
  const value = on ? '1' : '0';
  lsSet(prefix + id, value);
  deferred.delete(id);
  enabled.set(id, on);
  return lsGet(prefix + id) === value;
}
