// The Insights page's empty-state copy, driven by the scheduled-run config
// (error-handling-6-03): "off" only when the config says off, and a cadence
// whose scheduled runs keep failing is named with its last error.
import type { InsightsConfig, ScheduleAttempt } from '../../lib/api/types';

export type ScheduleCadence = 'daily' | 'weekly' | 'monthly';
const CADENCES: ScheduleCadence[] = ['daily', 'weekly', 'monthly'];

export type ScheduleAttemptWithNoActivity = ScheduleAttempt & { no_activity?: boolean };

export interface ScheduleCopy {
  /** The sentence appended to the empty state's body. */
  text: string;
  /** Show "Turn on scheduled reports" (only when nothing is on). */
  offerTurnOn: boolean;
  /** A scheduled cadence failed: offer Run now prominently. */
  failing: boolean;
}

export interface FailingSchedule {
  cadence: ScheduleCadence;
  period: string;
  attempts: number;
  error: string;
  gaveUp: boolean;
  at: string;
}

export function failingSchedules(cfg: InsightsConfig | null): FailingSchedule[] {
  if (!cfg) return [];
  const out: FailingSchedule[] = [];
  for (const c of CADENCES) {
    if (!cfg[c]) continue;
    const s = cfg.schedule_status?.[c] as ScheduleAttemptWithNoActivity | undefined;
    if (!s || s.no_activity) continue;
    out.push({
      cadence: c,
      period: s.period,
      attempts: s.attempts,
      error: s.last_error || 'No report was written.',
      gaveUp: s.gave_up,
      at: s.at,
    });
  }
  return out;
}

export function scheduleCopy(cfg: InsightsConfig | null): ScheduleCopy {
  if (!cfg) return { text: '', offerTurnOn: true, failing: false };
  const on = CADENCES.filter((c) => cfg[c]);
  if (on.length === 0) {
    return { text: 'Scheduled reports are off until you turn them on.', offerTurnOn: true, failing: false };
  }
  const failing = failingSchedules(cfg);
  if (failing.length > 0) {
    const first = failing[0];
    const runs = first.attempts === 1 ? 'the last run' : `the last ${first.attempts} runs`;
    const why = first.error ? `: ${first.error}` : '.';
    return {
      text: `Scheduled ${first.cadence} reports are on, but ${runs} didn’t produce a report${why}`,
      offerTurnOn: false,
      failing: true,
    };
  }
  for (const c of on) {
    const s = cfg.schedule_status?.[c] as ScheduleAttemptWithNoActivity | undefined;
    if (s?.no_activity) {
      return {
        text: `Scheduled ${on.join(', ')} reports are on; the latest ${c} period (${s.period}) had no agent activity.`,
        offerTurnOn: false,
        failing: false,
      };
    }
  }
  return { text: `Scheduled ${on.join(', ')} reports are on; the next one appears here once it runs.`, offerTurnOn: false, failing: false };
}
