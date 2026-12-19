// "Get the data out" helpers (T5). A consistent Copy-as-JSON / Export-CSV /
// Download-JSON affordance reused by Usage rollups, DB results, and Brokers peek.
// For data sets larger than the UI's preview cap, prefer a server-streamed
// export endpoint and feed the streamed text to `downloadText`; these client
// helpers cover what is already in memory.

import { copyTextOrThrow } from '../clipboard';
import { downloadBlob } from '../downloadBlob';

/** Copy a value to the clipboard as pretty JSON (strings are copied verbatim).
 *  Throws when the browser blocked the copy, so callers report a failure rather
 *  than toasting a success the clipboard never received. (The old body silently
 *  no-op'd whenever `navigator.clipboard` was absent — i.e. on every origin the
 *  browser de-privileges, which is exactly where the button looked broken.) */
export async function copyAsJson(value: unknown): Promise<void> {
  const text = typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  await copyTextOrThrow(text);
}

/** Confirm success only after the native save or browser handoff completes. */
export function downloadText(text: string, filename: string, mime = 'text/plain'): Promise<boolean> {
  if (typeof document === 'undefined') return Promise.resolve(false);
  return downloadBlob(new Blob([text], { type: mime }), filename);
}

/** Download a value as a `.json` file. */
export function downloadJson(value: unknown, filename: string): Promise<boolean> {
  const text = typeof value === 'string' ? value : JSON.stringify(value, null, 2);
  return downloadText(text, filename, 'application/json');
}

/**
 * Serialize an array of flat records to CSV and download it. Columns are the
 * union of all keys (stable first-seen order). Values containing `",\n` are
 * quoted/escaped per RFC 4180.
 */
export function exportCsv(rows: Record<string, unknown>[], filename: string): Promise<boolean> {
  const cols: string[] = [];
  const seen = new Set<string>();
  for (const r of rows) {
    for (const k of Object.keys(r)) {
      if (!seen.has(k)) {
        seen.add(k);
        cols.push(k);
      }
    }
  }
  const esc = (v: unknown): string => {
    let s = v == null ? '' : String(v);
    // Formula-injection guard: a STRING cell starting with = + - @ executes when
    // the CSV lands in a spreadsheet — neutralize with a leading apostrophe.
    // Non-string values (a bare -5 is data, not a formula) are left alone.
    if (typeof v === 'string' && /^[=+\-@]/.test(s)) s = `'${s}`;
    return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  };
  const lines = [cols.map(esc).join(',')];
  for (const r of rows) lines.push(cols.map((c) => esc(r[c])).join(','));
  return downloadText(lines.join('\n'), filename, 'text/csv');
}
