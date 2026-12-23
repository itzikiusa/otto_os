// Home's time zone and quiet hours: one pair for Catch up and Timeline, set in
// the page's ⋯ menu. Kept with the briefing's device preferences (one record
// per user and workspace), so what was saved there before still loads.
import {
  defaultBriefingPrefs,
  readBriefingPrefs,
  writeBriefingPrefs,
  type BriefingScope,
  type QuietHoursPref,
} from './briefing/prefs';

class HomeTime {
  timezone = $state(defaultBriefingPrefs().timezone);
  quietHours = $state.raw<QuietHoursPref>(defaultBriefingPrefs().quietHours);

  sync(scope: BriefingScope): void {
    const prefs = readBriefingPrefs(scope);
    this.timezone = prefs.timezone;
    this.quietHours = prefs.quietHours;
  }

  /** false when the device kept nothing (storage full, no workspace). */
  save(scope: BriefingScope, timezone: string, quietHours: QuietHoursPref): boolean {
    if (!writeBriefingPrefs(scope, { ...readBriefingPrefs(scope), timezone, quietHours })) return false;
    this.timezone = timezone;
    this.quietHours = quietHours;
    return true;
  }
}

export const homeTime = new HomeTime();
