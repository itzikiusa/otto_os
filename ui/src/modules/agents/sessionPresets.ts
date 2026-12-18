import { safeJsonParse } from '../../lib/safeJson.ts';
import type { LimitsResp } from '../../lib/api/types/usage-limits.ts';
import { normalizeEffort, type EffortLevel } from '../../lib/providerModels.ts';

// Preserve the existing per-device defaults. Explicit presets are separate,
// scoped to the signed-in user, workspace and launch mode.
const PREFS_KEY = 'otto_new_session_prefs';
type Prefs = { provider?: string; browser?: boolean };
export function loadPrefs(): Prefs {
  try {
    const raw = localStorage.getItem(PREFS_KEY);
    const v: unknown = safeJsonParse<unknown>(raw, null);
    return v && typeof v === 'object' ? (v as Prefs) : {};
  } catch {
    return {};
  }
}
export function savePrefs(p: Prefs): void {
  try {
    localStorage.setItem(PREFS_KEY, JSON.stringify(p));
  } catch {
    /* private window / blocked storage: nothing is remembered */
  }
}

// A preset may narrow access, never remember or enable a grant. Old presets
// carry no restriction and keep the launch form's current choices.
export type LaunchPreset = {
  name: string;
  provider: string;
  model: string;
  effort: EffortLevel | null;
  restriction?: 'supervised' | 'browser-off';
};
export function presetKey(user: string, workspace: string, mode: 'terminal' | 'chat'): string {
  return 'otto.launch.presets.v1.' + JSON.stringify([user, workspace, mode]);
}

// Serialize only this allowlist even when a caller hands us richer live state.
export function projectPreset(value: unknown): LaunchPreset | null {
  if (!value || typeof value !== 'object') return null;
  const { name, provider, model, effort, restriction } = value as Record<string, unknown>;
  if (typeof name !== 'string' || !name.trim() || name.length > 80 || typeof provider !== 'string' ||
      !provider.trim() || typeof model !== 'string' || /[\u0000-\u001f]/.test(name + model + provider)) return null;
  const level = normalizeEffort(effort);
  if (effort !== null && !level) return null;
  if (restriction !== undefined && restriction !== 'supervised' && restriction !== 'browser-off') return null;
  return { name: name.trim(), provider, model, effort: level, ...(restriction ? { restriction } : {}) };
}

export function decodePresets(raw: string | null): LaunchPreset[] | null {
  if (raw === null) return [];
  try {
    const values: unknown = safeJsonParse<unknown>(raw, null);
    if (!Array.isArray(values)) return null;
    const seen = new Set<string>();
    const items: LaunchPreset[] = [];
    for (const value of values) {
      const preset = projectPreset(value);
      if (!preset || seen.has(preset.name.toLowerCase())) return null;
      seen.add(preset.name.toLowerCase());
      items.push(preset);
    }
    return items;
  } catch {
    return null;
  }
}

// A preview must describe the login that would actually start. Never use
// another account's balance, a model bucket, or a window that has rolled over.
export function presetCapacity(data: LimitsResp | null, provider: string, accountId: string | undefined, now: number): string | null {
  if (!data || !Number.isFinite(now) || !(data.stale_after_secs > 0)) return null;
  const matches = data.accounts.filter(a => a.provider === provider && (accountId
    ? a.source === 'account' && a.account_id === accountId
    : a.source === 'default' && a.account_id === null));
  const [a] = matches;
  if (matches.length !== 1 || a.status !== 'ok' || a.check?.error) return null;
  if (a.limit_reached) return null;
  const rows = a.windows.flatMap(w => {
    const age = now - Date.parse(w.observed_at ?? a.taken_at ?? '');
    const left = w.left_percent;
    if (!['primary', 'secondary'].includes(w.id) || w.active === false || w.reset_since_snapshot ||
        (w.resets_at && !(Date.parse(w.resets_at) > now)) || !(age >= 0 && age < data.stale_after_secs * 1000) ||
        left === null || !(left >= 0 && left <= 100)) return [];
    return [w.name + ' ' + left + '% left'];
  });
  return rows.join(' · ') || null;
}
