import { safeJsonParseResult } from '../../lib/safeJson.ts';
import { ssGet, ssSet, ssRemove } from '../../lib/storage.ts';

// A manual checkpoint for this tab, purged with account data by auth.svelte.
// A package File, request body, submit intent or provider copy never belongs
// here. Scope includes both owners even for impersonated sessions.
const STORAGE = 'otto.skillTabDrafts.v1';

export type SkillTabDraft =
  | { kind: 'edit'; text: string; anchor: number; head: number; base: string; preview: boolean }
  | { kind: 'new'; template: 'blank' | 'bundled'; name: string; description: string; category: string; fromBundled: string };

export function draftKey(origin: string, owner: string | undefined, actor: string | undefined,
  workspace: string | null, skill: string | null): string | null {
  return origin && owner && actor ? JSON.stringify([origin, owner, actor, workspace, skill]) : null;
}

function slots(): Record<string, SkillTabDraft> | null {
  const res = safeJsonParseResult(ssGet(STORAGE) ?? '{}');
  if (!res.ok) return null;
  const value = res.value;
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, SkillTabDraft>)
    : null;
}

export function tabDraft(key: string | null): SkillTabDraft | null {
  if (!key) return null;
  const value = slots()?.[key];
  if (value?.kind === 'edit' && typeof value.text === 'string' && typeof value.preview === 'boolean' &&
    typeof value.base === 'string' && /^[a-f0-9]{64}$/.test(value.base) &&
    [value.anchor, value.head].every(n => Number.isInteger(n) && n >= 0 && n <= value.text.length)) return value;
  if (value?.kind === 'new' && (value.template === 'blank' || value.template === 'bundled') &&
    [value.name, value.category, value.description, value.fromBundled].every(s => typeof s === 'string')) return value;
  return null;
}

// Storage writes can fail silently (quota or blocked storage). A success
// message requires the exact content to be readable from the same tab.
export function updateTabDraft(key: string, value: SkillTabDraft | null): boolean {
  const all = slots();
  if (!all) return false;
  if (value) all[key] = value;
  else delete all[key];
  if (!Object.keys(all).length) {
    ssRemove(STORAGE);
    return ssGet(STORAGE) == null;
  }
  const json = JSON.stringify(all);
  ssSet(STORAGE, json);
  return ssGet(STORAGE) === json;
}
