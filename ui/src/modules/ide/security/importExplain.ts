import { loadErrorText } from '../../../lib/loadError.ts';
import { plural } from '../../../lib/plural.ts';

// What a saved-report import means while it runs and when it stops early.
// The daemon saves a report in one transaction: the whole report or nothing
// (I14: interrupted imports left 0 or 1 complete report, never part of one).
// The browser cannot cancel that write, so the wording never promises it.

const MiB = 1024 * 1024;
const size = (bytes: number) => bytes >= MiB ? (bytes / MiB).toFixed(1) + ' MiB' : Math.max(1, Math.round(bytes / 1024)) + ' KiB';

export function importingNote(file: { name: string; size: number }) {
  return {
    title: `Importing ${file.name} · ${size(file.size)}`,
    body: 'Otto saves the whole report or nothing. If you leave before it finishes, check the report list before importing this file again.',
  };
}

/** A refusal (4xx) saved nothing; a lost reply may have saved the whole report. */
export function importFailure(e: unknown): { title: string; body: string; unknown: boolean } {
  const status = typeof e === 'object' && e && 'status' in e && typeof (e as { status: unknown }).status === 'number'
    ? (e as { status: number }).status : 0;
  if (status >= 400 && status < 500) {
    return { title: 'Import refused', body: loadErrorText(e) + ' Nothing was saved.', unknown: false };
  }
  return {
    title: 'Import result unknown',
    body: 'The reply did not arrive. Otto saves the whole report or nothing, so check the report list before importing again to avoid a second copy.',
    unknown: true,
  };
}

/** Where the occurrence pager is, and what the next press adds. */
export function occurrenceRange(shown: number, total: number, page: number) {
  const visible = Math.min(shown, total);
  const next = Math.min(page, Math.max(0, total - visible));
  return {
    label: `Showing 1–${visible} of ${plural(total, 'occurrence')}`,
    more: next ? `Show ${next} more` : '',
    last: next === 0,
  };
}
