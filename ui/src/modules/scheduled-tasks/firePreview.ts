import { getDateTimeFormat } from '../../lib/intlCache.ts';
// The "Next fires" preview of the schedule form: one fire time's label, and
// the sentence a screen reader hears for a preview (the visible line is
// inserted with its text, which VoiceOver doesn't speak — the page passes
// this to announce()).

export interface FirePreview {
  times: string[];
  tz: string;
  error: string;
}

const FIRE_FMT_CACHE_MAX = 64;
const fireFmtByTz = new Map<string, Intl.DateTimeFormat | null>();
const FALLBACK_FIRE_FMT = getDateTimeFormat(undefined, {
  year: 'numeric',
  month: 'numeric',
  day: 'numeric',
  hour: 'numeric',
  minute: '2-digit',
  second: '2-digit',
});

function fireFmtFor(tz: string): Intl.DateTimeFormat | null {
  if (fireFmtByTz.has(tz)) return fireFmtByTz.get(tz)!;
  let fmt: Intl.DateTimeFormat | null = null;
  try {
    fmt = getDateTimeFormat(undefined, { timeZone: tz, timeZoneName: 'shortOffset', weekday: 'short', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  } catch {
    fmt = null;
  }
  if (fireFmtByTz.size >= FIRE_FMT_CACHE_MAX) fireFmtByTz.clear();
  fireFmtByTz.set(tz, fmt);
  return fmt;
}

/** A fire time in the schedule's own timezone ("Mon, Oct 27, 09:00"). */
export function fireLabel(at: string, tz: string): string {
  const d = new Date(at);
  const fmt = fireFmtFor(tz);
  try {
    return (fmt ?? FALLBACK_FIRE_FMT).format(d);
  } catch {
    return d.toString();
  }
}

/** What the preview says, as one sentence: the error, the next three fires, or none. */
export function previewSpeech(p: FirePreview, enabled = true): string {
  if (p.error) return p.error;
  if (!p.times.length) return 'This schedule has no upcoming run.';
  return `${enabled ? 'Next fires' : 'If enabled'}: ${p.times.slice(0, 3).map((at) => fireLabel(at, p.tz)).join(', ')}`;
}
