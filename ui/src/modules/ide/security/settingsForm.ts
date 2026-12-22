// The scan settings form of the Security page: what it starts from, and what it does when
// the saved settings or schedule change in another window.
import type { ProjectScans, ScanSettings } from '../../../lib/api/types';

export interface SettingsForm { settings: ScanSettings; excludes: string; cron: string; timezone: string }

/** A form holding the saved version (copies, so editing never touches the report). */
export function settingsForm(saved: Pick<ProjectScans, 'settings' | 'schedule'>): SettingsForm {
  const s = saved.settings;
  return {
    settings: {
      ...s,
      checks: [...s.checks],
      excludes: [...s.excludes],
      include_tests: s.include_tests ?? true,
      excluded_roots: [...(s.excluded_roots ?? [])],
      root_excludes: Object.fromEntries(Object.entries(s.root_excludes ?? {}).map(([k, v]) => [k, [...v]])),
    },
    excludes: s.excludes.join('\n'),
    cron: saved.schedule?.cron ?? '',
    timezone: saved.schedule?.timezone ?? Intl.DateTimeFormat().resolvedOptions().timeZone ?? 'UTC',
  };
}

/** What the form saves. */
export function formSettings({ settings, excludes }: Pick<SettingsForm, 'settings' | 'excludes'>): ScanSettings {
  return {
    ...settings,
    excludes: excludes.split('\n').map((line) => line.trim()).filter(Boolean),
    include_tests: settings.include_tests ?? true,
    excluded_roots: settings.excluded_roots ?? [],
    root_excludes: settings.root_excludes ?? {},
  };
}

/** Two forms with the same values have the same key. */
export function formKey({ settings, excludes, cron, timezone }: SettingsForm): string {
  return JSON.stringify([{ ...settings, checks: [...settings.checks].sort() }, excludes, cron, timezone]);
}

/** `saved`: the version the form started from ('' = take what comes), `form`: as it is now,
 *  `next`: the version saved now. `moved`: the edits stay and the person is told. */
export function settingsStep(saved: string, form: string, next: string): 'same' | 'load' | 'moved' {
  if (saved === next) return 'same';
  return !saved || form === saved || form === next ? 'load' : 'moved';
}
