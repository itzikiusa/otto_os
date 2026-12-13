import { loadErrorText } from './loadError.ts';

const impact = {
  reports: 'Report history is unavailable.',
  health: 'Otto could not check which features are ready.',
  schedule: 'Scheduled report times cannot be checked or edited.',
};

/** A missing collection endpoint tells us nothing about an individual report. */
export function insightsReadError(area: keyof typeof impact, e: unknown): string {
  const status = e && typeof e === 'object' && 'status' in e ? e.status : undefined;
  if (status === 404) return `${impact[area]} Check that your Otto daemon supports this feature.`;
  if (status === 408 || status === 504 || e instanceof TypeError || (e instanceof Error && /timeout|timed out/i.test(e.message))) {
    return `${impact[area]} Check the connection to Otto and retry.`;
  }
  return `${impact[area]} ${loadErrorText(e)}`;
}
