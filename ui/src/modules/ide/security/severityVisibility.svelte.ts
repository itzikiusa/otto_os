import { safeJsonParse } from '../../../lib/safeJson.ts';
import type { SecurityScanDetail, SecuritySeverity } from '../../../lib/api/types';
import { lsGet, lsRemove, lsSet } from '../../../lib/storage';
import { SEVERITY_ORDER } from './securityViewModel';

function readHidden(key: string): SecuritySeverity[] {
  try {
    const saved: unknown = safeJsonParse<unknown>(lsGet(key), []);
    return Array.isArray(saved) ? SEVERITY_ORDER.filter(level => saved.includes(level)) : [];
  } catch {
    return [];
  }
}

// View preferences only. The report, exports, diagnostics and review records
// remain complete. The Security page is keyed by project id in IdePage.
export class SeverityVisibility {
  private readonly key: string;
  private current = $state('all');
  hidden = $state.raw<SecuritySeverity[]>([]);

  constructor(projectId: string, priority: string) {
    this.key = 'otto.security.hiddenSeverities.' + projectId;
    this.hidden = readHidden(this.key);
    this.current = this.hidden.some(level => level === priority) ? 'all' : priority;
  }

  private save(levels: SecuritySeverity[]) {
    this.hidden = levels;
    if (levels.length) lsSet(this.key, JSON.stringify(levels));
    else lsRemove(this.key);
  }

  get priority() { return this.current; }

  // An explicit choice in the severity menu or summary reveals that level.
  set priority(value: string) {
    if (this.hidden.some(level => level === value)) this.save(this.hidden.filter(level => level !== value));
    this.current = value;
  }

  toggle(level: SecuritySeverity, detail: SecurityScanDetail | null, selected: Set<string>) {
    if (this.hidden.includes(level)) {
      this.save(this.hidden.filter(item => item !== level));
      return;
    }
    if (this.current === level) this.current = 'all';
    this.save([...this.hidden, level]);
    // A later bulk action must not review a finding the user just hid.
    if (selected.size) {
      for (const row of detail?.findings ?? []) if (row.severity === level) selected.delete(row.fingerprint);
    }
  }

  showAll() {
    if (this.hidden.length) this.save([]);
  }

  visible(detail: SecurityScanDetail | null): SecurityScanDetail | null {
    if (!detail || !this.hidden.length) return detail;
    const excluded = new Set(this.hidden);
    return { ...detail, findings: detail.findings.filter(row => !excluded.has(row.severity)) };
  }
}
