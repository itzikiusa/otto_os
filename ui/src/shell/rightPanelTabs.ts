import { safeJsonParseArray } from '../lib/safeJson.ts';
// Pure tab-strip helpers for the on-demand Side panel (shell/RightPanel.svelte,
// lib/stores/rightPanel.svelte.ts). Kept rune-free so unit/rightTabs.test.ts
// exercises every edge case directly under node --test.

/** Parse persisted open tab ids (`string[]`), deduplicated and sanitized. */
export function parseOpenTabs(raw: string | null): string[] {
  try {
    const v: unknown = safeJsonParseArray<unknown>(raw, []);
    if (!Array.isArray(v)) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const item of v) {
      if (typeof item === 'string' && item.length > 0 && !seen.has(item)) {
        seen.add(item);
        out.push(item);
      }
    }
    return out;
  } catch {
    return [];
  }
}

/** Resolve open tabs visible on the current page: saved open tabs that exist in
 *  `available` (preserving open order), always including `shown` when available
 *  so the active tab is never hidden from the header strip. */
export function resolveOpenTabs<T extends { id: string }>(
  available: readonly T[],
  openIds: readonly string[],
  shown: string | null,
): T[] {
  const byId = new Map<string, T>();
  for (let i = 0; i < available.length; i++) byId.set(available[i].id, available[i]);
  const out: T[] = [];
  const seen = new Set<string>();
  for (let i = 0; i < openIds.length; i++) {
    const id = openIds[i];
    const tab = byId.get(id);
    if (tab && !seen.has(id)) {
      seen.add(id);
      out.push(tab);
    }
  }
  if (shown && !seen.has(shown)) {
    const active = byId.get(shown);
    if (active) out.push(active);
  }
  return out;
}

/** Ensure `id` is in the persisted open-tab list (returns the same ref if present). */
export function addOpenTab(openIds: readonly string[], id: string): string[] {
  if (!id || openIds.includes(id)) return openIds as string[];
  return [...openIds, id];
}

/** Close `closingId` and choose the next active tab among the remaining visible
 *  open tabs (`null` means no open tabs remain on this page -> collapse drawer). */
export function removeOpenTab(
  openIds: readonly string[],
  availableIds: readonly string[],
  closingId: string,
  activeId: string | null,
): { openIds: string[]; nextActive: string | null } {
  const avail = new Set(availableIds);
  const visibleBefore: string[] = [];
  for (let i = 0; i < openIds.length; i++) {
    const id = openIds[i];
    if (avail.has(id) && !visibleBefore.includes(id)) visibleBefore.push(id);
  }
  if (activeId && avail.has(activeId) && !visibleBefore.includes(activeId)) {
    visibleBefore.push(activeId);
  }

  const nextIds = openIds.filter((id) => id !== closingId);
  const remainingVisible = visibleBefore.filter((id) => id !== closingId);

  if (remainingVisible.length === 0) {
    return { openIds: nextIds, nextActive: null };
  }
  if (activeId && activeId !== closingId && remainingVisible.includes(activeId)) {
    return { openIds: nextIds, nextActive: activeId };
  }
  const idx = visibleBefore.indexOf(closingId);
  const pick = idx >= 0 ? Math.min(idx, remainingVisible.length - 1) : 0;
  return { openIds: nextIds, nextActive: remainingVisible[pick] ?? null };
}

/** Keep only `keepId` in the open-tab list ("Close other tabs"). */
export function keepOnlyOpenTab(openIds: readonly string[], keepId: string): string[] {
  if (!keepId) return [];
  return openIds.length === 1 && openIds[0] === keepId ? (openIds as string[]) : [keepId];
}
