// The editor follows the latest completed file report, even when a person
// is reading an older one. Keep its secondary failure and retry independent.
import { api } from '../../../lib/api/client';
import type { SecurityScanDetail, SecurityScanSummary } from '../../../lib/api/types';
import { loadErrorText } from '../../../lib/loadError';
import type { IdeDiagnostic } from '../store/ideTypes';
import { diagnostics } from './projectSecurityData';

export class EditorReportRefresh {
  error = $state('');
  retrying = $state(false);
  last?: SecurityScanSummary;
  private generation = 0;

  invalidate(clearError = false): void {
    this.generation++;
    this.retrying = false;
    if (clearError) this.error = '';
  }

  async update(
    base: string, latest: SecurityScanSummary | undefined, known: SecurityScanDetail | null,
    publish: (items: IdeDiagnostic[]) => void, options: { signal?: AbortSignal; retry?: boolean } = {},
  ): Promise<void> {
    const current = ++this.generation;
    this.retrying = !!options.retry;
    try {
      const report = !latest ? null : known?.scan.id === latest.id ? known :
        await api.bg.get<SecurityScanDetail>(`${base}/scans/${latest.id}`, options.signal);
      if (current !== this.generation) return;
      publish(report ? diagnostics(report) : []);
      this.last = latest;
      this.error = '';
    } catch (e) {
      if (current === this.generation) this.error = loadErrorText(e);
    } finally {
      if (current === this.generation) this.retrying = false;
    }
  }
}
