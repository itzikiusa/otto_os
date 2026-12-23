// How long something took, in words with a space and whole unit names a person reads at a
// glance: "8 s", "1 min 52 s", "2 h 48 min". Pure; unit-tested in ui/unit/workflowRunTime.test.ts.

const join = (big: string, small: string): string => (small ? `${big} ${small}` : big);

/** A measured time: "0.4 s", "38 s", "3 min 12 s", "1 h 5 min". */
export function spanWords(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms / 100) / 10)} s`;
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  if (s < 3600) return join(`${Math.floor(s / 60)} min`, s % 60 ? `${s % 60} s` : '');
  return roughSpan(ms);
}

/** A time that goes on, or lies back: seconds only under a minute ("18 s", "4 min", "1 h 5 min"). */
export function roughSpan(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min`;
  const m = Math.floor((s % 3600) / 60);
  return join(`${Math.floor(s / 3600)} h`, m ? `${m} min` : '');
}

/** "3 min ago", "just now", "2 days ago". */
export function ago(ms: number): string {
  if (ms < 60_000) return 'just now';
  const days = Math.floor(ms / 86_400_000);
  return days ? `${days} ${days === 1 ? 'day' : 'days'} ago` : `${roughSpan(ms)} ago`;
}
