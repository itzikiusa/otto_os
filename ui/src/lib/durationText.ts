// How long a turn or a step took, for the conversations. Apart from
// statusWords.ts, which the shell loads. Pure (unit/statusWords.test.ts).
import { elapsed } from './statusWords.ts';

/** How long a turn or a step ran, to the second: "0 s", "14 s", "2 min 14 s",
 *  "1 min", "1 h 3 min". */
export function elapsedText(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  return s > 60 && s < 3600 && s % 60 ? `${Math.floor(s / 60)} min ${s % 60} s` : elapsed(ms, { long: true });
}

/** {@link elapsedText}, with "820 ms" under a second; '' for no length. */
export function durationText(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return '';
  return ms < 1000 ? `${Math.round(ms)} ms` : elapsedText(ms);
}
