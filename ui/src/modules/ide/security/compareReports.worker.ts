// A File/Blob crosses the worker boundary without parsing a multi-megabyte
// export in the webview. The second file is never sent to the daemon.
import { compareSavedReports, InputError, type ReportComparison, type ReportReference } from './compareReports.mjs';

import { fileIdentity, type Pair } from './comparisonNotes';
import { safeJsonParseResult } from '../../../lib/safeJson.ts';
export type Compared = { result: ReportComparison; pair?: Pair } | { error: string };
const send = self.postMessage as (message: Compared) => void;

// A notes file identifies a reference by its side and sorted position.
// Sort identically across locales, including when two paths differ by case.
const compareText = (a: string, b: string) => a < b ? -1 : a > b ? 1 : 0;
function byLocation(a: ReportReference, b: ReportReference) {
  return compareText(a.file, b.file) || a.line - b.line || (a.column ?? 0) - (b.column ?? 0)
    || compareText(a.rule, b.rule);
}

self.onmessage = async ({ data }: MessageEvent<{ saved: Blob; candidate: File }>) => {
  try {
    const leftRes = safeJsonParseResult<unknown>(await data.saved.text());
    if (!leftRes.ok) throw leftRes.error;
    const rightRes = safeJsonParseResult<unknown>(await data.candidate.text());
    if (!rightRes.ok) throw rightRes.error;
    const left = leftRes.value;
    const right = rightRes.value;
    const result = await compareSavedReports(left, right, { details: true, allowUnverified: true });
    const { leftOnly, rightOnly, ambiguous, common } = result.details;
    leftOnly.sort(byLocation);
    rightOnly.sort(byLocation);
    common.sort((a, b) => byLocation(a.left, b.left));
    for (const group of ambiguous) {
      group.left.sort(byLocation);
      group.right.sort(byLocation);
    }
    ambiguous.sort((a, b) => byLocation(a.left[0], b.left[0]));
    // The identity binds locally exported notes to both exact inputs. Plain
    // HTTP contexts without Web Crypto can still display the comparison.
    let pair: Pair | undefined;
    if (self.crypto?.subtle) {
      try {
        pair = { saved: await fileIdentity(data.saved), file: await fileIdentity(data.candidate) };
      } catch { /* file access changed, leave the comparison read-only */ }
    }
    send({ result, pair });
  } catch (error) {
    // The native JSON error can quote a portion of the user's file.
    if (error instanceof InputError && error.message === 'provenance_digest_unavailable') {
      send({ error: 'Open Otto on this Mac or via HTTPS to compare this saved report.' });
    } else if (error instanceof InputError && /provenance|revision|root|inconsistent_runs/.test(error.message)) {
      send({ error: 'Repository, revision or root information conflicts. Choose reports for the same checkout.' });
    } else {
      send({ error: 'Choose a SARIF 2.1.0 JSON file with a tool name and results.' });
    }
  }
};
