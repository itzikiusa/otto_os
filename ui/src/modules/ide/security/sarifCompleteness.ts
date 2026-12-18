// Pure SARIF completeness checks for the export confirmation. Kept free of
// the API client so unit tests can import it directly.

type SarifRunShape = {
  results?: unknown;
  properties?: { ottoIncomplete?: unknown };
  invocations?: { executionSuccessful?: unknown; toolExecutionNotifications?: { level?: unknown; message?: { text?: unknown } }[] }[];
};

/** Whether a SARIF document reports a finished, complete scan. SARIF 2.1 marks
 *  a run that did not finish with `invocations[].executionSuccessful: false`
 *  and Otto adds `properties.ottoIncomplete`; either one, or a run without a
 *  results array, means an empty result list is NOT a clean scan. */
export function sarifCompleteness(sarif: unknown): { incomplete: boolean; reasons: string[] } {
  const runs = (sarif as { runs?: unknown } | null)?.runs;
  if (!Array.isArray(runs) || runs.length === 0) return { incomplete: true, reasons: ['The SARIF report has no runs.'] };
  let incomplete = false;
  const reasons: string[] = [];
  const seenReasons = new Set<string>();
  for (const raw of runs as SarifRunShape[]) {
    const run = raw ?? {};
    if (run.properties?.ottoIncomplete === true || !Array.isArray(run.results)) incomplete = true;
    for (const invocation of Array.isArray(run.invocations) ? run.invocations : []) {
      if (invocation?.executionSuccessful === false) incomplete = true;
      for (const note of Array.isArray(invocation?.toolExecutionNotifications) ? invocation.toolExecutionNotifications : []) {
        const text = note?.message?.text;
        if (note?.level === 'error' && typeof text === 'string' && text && !seenReasons.has(text)) {
          seenReasons.add(text);
          reasons.push(text);
        }
      }
    }
  }
  return { incomplete, reasons: incomplete ? reasons : [] };
}

export type ExportOutcome = { message: string; warning?: string };

/** The confirmation for a SARIF download: an incomplete scan is a warning
 *  that says why, never a plain "Exported" success that reads as clean. */
export function sarifExportOutcome(sarif: unknown): ExportOutcome {
  const { incomplete, reasons } = sarifCompleteness(sarif);
  if (!incomplete) return { message: 'Exported SARIF report' };
  const reason = reasons[0] ?? 'A scanner did not finish.';
  return {
    message: 'Exported SARIF for an incomplete scan',
    warning: `The scan did not finish, so missing findings are not a clean result. ${reason.length > 400 ? reason.slice(0, 399) + '…' : reason}`,
  };
}
