// Keeps the sidebar's "8% left" (planLeft.svelte.ts) current. Loaded after
// first paint (shell/installShell.svelte.ts). The limits move slowly, so this
// asks every five minutes while the window is visible; a page that shows them
// has its own faster poller, and both write the one answer (usageLimits).
import { api } from '../api/client';
import type { LimitsResp } from '../api/types/usage-limits';
import { LOW_LEFT_PERCENT, limitsLeft } from '../limitsLeft';
import { liveQuery } from '../live';
import { auth } from './auth.svelte';
import { planLeft } from './planLeft.svelte';
import { limits } from './usageLimits.svelte';

const EVERY_MS = 300_000;

/** One background read; an answer another page just got is not asked again. */
export async function readPlanLimits(signal?: AbortSignal): Promise<void> {
  if (limits.data && !limits.error && Date.now() - limits.lastReadAt < EVERY_MS / 2) return;
  const user = auth.me?.id;
  const resp = await api.bg.get<LimitsResp>('/usage/limits', signal);
  if (!signal?.aborted && user === auth.me?.id) limits.set(resp);
}

export function installPlanLeft(): () => void {
  return $effect.root(() => {
    $effect(() => {
      if (auth.phase !== 'ready' || !auth.me?.id || !auth.can('usage', 'view')) return;
      const q = liveQuery({ run: readPlanLimits, on: [], fallbackMs: EVERY_MS, safetyMs: EVERY_MS, hidden: 'pause' });
      return () => {
        q.stop();
        planLeft.low = null;
      };
    });
    $effect(() => {
      const least = limitsLeft(limits.data, limits.now)[0];
      planLeft.low = least && least.left < LOW_LEFT_PERCENT ? least : null;
    });
  });
}
