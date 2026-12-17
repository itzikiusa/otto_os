// "Run with Coverage" in the editor and the Run panel: the report of one coverage run (the
// one that finished last, or the one opened in the Run panel), drawn in the gutter until
// hidden. Reports come from `GET /ide/runs/{id}/coverage`.
import { api } from '../../../lib/api/client';
import { loadErrorText } from '../../../lib/loadError';
import type { IdeCoverageFile, IdeCoverageReport, IdeCoverageResp } from '../../../lib/api/types';
import type { CoverageLines } from '../../../lib/components/cm-coverage-gutter';

class IdeCoverageState {
  runId = $state<string | null>(null);
  report = $state.raw<IdeCoverageReport | null>(null);
  /** Whether the editor gutter shows the report. */
  visible = $state(false);
  loadError = $state<string | null>(null);
  #byPath = $state.raw(new Map<string, IdeCoverageFile>());
  #seq = 0;
  #abort: AbortController | null = null;

  /** Fetch `runId`'s report and show it in the editor; `resolve` maps a report path to a tab
   *  path. The report already loaded is kept unless `force` (Retry). */
  async load(runId: string, resolve: (path: string) => string, force = false): Promise<void> {
    if (this.runId === runId && !force) return;
    const seq = ++this.#seq;
    this.#abort?.abort();
    const ac = new AbortController();
    this.#abort = ac;
    this.runId = runId;
    this.loadError = null;
    try {
      const resp = await api.get<IdeCoverageResp>(`/ide/runs/${encodeURIComponent(runId)}/coverage`, ac.signal);
      if (seq !== this.#seq || ac.signal.aborted || this.runId !== runId) return;
      this.report = resp.report;
      this.#byPath = new Map(resp.report.files.map((f) => [resolve(f.path), f]));
      this.visible = true;
    } catch (e) {
      if (seq !== this.#seq || ac.signal.aborted || this.runId !== runId) return;
      this.report = null;
      this.#byPath = new Map();
      this.loadError = loadErrorText(e);
    } finally {
      if (this.#abort === ac) this.#abort = null;
    }
  }

  /** The gutter lines for an open tab, or null when hidden or not in the report. */
  linesFor(path: string): CoverageLines | null {
    return this.visible ? (this.#byPath.get(path) ?? null) : null;
  }
}

export const ideCoverage = new IdeCoverageState();
