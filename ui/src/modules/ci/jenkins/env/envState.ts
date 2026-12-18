import { safeJsonParse } from '../../../../lib/safeJson.ts';
// Kept state of the build page's Environments tab (DESIGN §6 "Other tabs":
// the two rows compared, the releases filter; plus the source card's kind and
// the tab's scroll), per connection + job and per window. In memory for an
// instant return, saved to localStorage (debounced) for a reload or restart;
// entries untouched for 30 days are dropped.
import { lsGet, lsSet } from '../../../../lib/storage';
import { winKey } from '../../../../lib/win';

export type SourceKind = 'all' | 'branch' | 'tag';

export interface EnvViewState {
  /** Environment names picked to compare, oldest pick first (at most two). */
  compare: string[];
  /** The source card's "name contains" text; null = the link's saved filter. */
  filter: string | null;
  kind: SourceKind;
  scroll: number;
  /** Last change, epoch ms. */
  at: number;
}

export const MAX_AGE_MS = 30 * 24 * 3600 * 1000;
const KEY = 'otto.ci.jenkins.env.v1';
const SAVE_MS = 300;

const fresh = (): EnvViewState => ({ compare: [], filter: null, kind: 'all', scroll: 0, at: 0 });
const keyOf = (controller: string, job: string) => `${controller}\n${job}`;

let mem: Map<string, EnvViewState> | null = null;
let timer: ReturnType<typeof setTimeout> | null = null;

function loaded(): Map<string, EnvViewState> {
  if (mem) return mem;
  mem = new Map();
  try {
    const raw = safeJsonParse<Record<string, Partial<EnvViewState>>>(lsGet(winKey(KEY)), {});
    const cutoff = Date.now() - MAX_AGE_MS;
    for (const [k, s] of Object.entries(raw)) {
      if (s && typeof s === 'object' && (s.at ?? 0) >= cutoff) mem.set(k, { ...fresh(), ...s });
    }
  } catch {
    /* unreadable: start fresh */
  }
  return mem;
}

export function flushEnvViewState(): void {
  if (timer) clearTimeout(timer);
  timer = null;
  if (mem) lsSet(winKey(KEY), JSON.stringify(Object.fromEntries(mem)));
}

export function getEnvViewState(controller: string, job: string): EnvViewState {
  return loaded().get(keyOf(controller, job)) ?? fresh();
}

export function setEnvViewState(controller: string, job: string, patch: Partial<EnvViewState>): EnvViewState {
  const next = { ...getEnvViewState(controller, job), ...patch, at: Date.now() };
  loaded().set(keyOf(controller, job), next);
  timer ??= setTimeout(flushEnvViewState, SAVE_MS);
  return next;
}

/** Tap a row to compare: toggles it; a third pick drops the oldest. */
export function togglePick(picked: readonly string[], name: string): string[] {
  if (picked.includes(name)) return picked.filter((n) => n !== name);
  return [...picked, name].slice(-2);
}

/** Drop the memory (not the disk): a test's "reload". */
export function forgetEnvViewStateMemoryForTests(): void {
  if (timer) clearTimeout(timer);
  timer = null;
  mem = null;
}

if (typeof window !== 'undefined') {
  window.addEventListener('pagehide', flushEnvViewState);
}
