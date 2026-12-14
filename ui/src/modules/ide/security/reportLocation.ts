import type { SecurityFinding } from '../../../lib/api/types';

// Presentation only. A path convention doesn't establish how the file is used.
export function testContext(path: string): 'Test file' | 'Test helper' | 'Test fixture' | null {
  const parts = path.split(/[\\/]/);
  const name = parts.pop();
  if (!name) return null;
  if (parts.some(part => /^(?:__fixtures__|fixtures?|test[-_]?fixtures?|test[-_]?data)$/i.test(part))) return 'Test fixture';
  const testDir = parts.findIndex(part => /^(?:__tests__|tests?|specs?|e2e|integration[-_]?tests?)$/i.test(part));
  if (/^tests?[-_]?(?:utils?|helpers?)\./i.test(name)) return 'Test helper';
  if (/^.+_test\.go$/i.test(name) || /^(?:test_.+|.+_test)\.py$/i.test(name)
    || /\.(?:test|spec)\.[cm]?[jt]sx?$/i.test(name) || /_(?:test|spec)\.rb$/i.test(name)
    || /(?:Test|Tests|Spec)\.(?:java|kt|scala|cs|swift)$/.test(name)) return 'Test file';
  if (parts.some(part => /^tests?[-_]?(?:utils?|helpers?|support|kit)$/i.test(part))) return 'Test helper';
  if (testDir >= 0 && parts.some((part, i) => i > testDir && /^(?:utils?|helpers?|support)$/i.test(part))) return 'Test helper';
  return testDir >= 0 ? 'Test file' : null;
}

/** Only a commit reference from the exporter’s history sentence is a location. */
export function historyCommit(finding: Pick<SecurityFinding, 'engine' | 'check' | 'description'>): string | null {
  if (finding.engine !== 'gitleaks' || finding.check !== 'secret') return null;
  return /\bdetected a potential secret in git history \(commit ([0-9a-f]{7,40})\)\./i.exec(finding.description)?.[1] ?? null;
}
