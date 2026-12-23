// The Security page's overview as the daemon really sends it, recorded from the
// isolated E2E daemon into `unit/fixtures/security-overview.daemon.json`.
//
// Hand-written mocks drifted into a shape the daemon never sends: they left out
// `verifier_catalog`, whose C and C++ rows share one `module`, so a list keyed
// by `module` threw only in the real app and Settings opened to nothing. The
// spec's mocks now start from this recording, and `checkOverviewFixture` fails
// when the daemon's overview stops matching it.
//
// Re-record after an intended daemon change:
//   OTTO_E2E_RECORD_SECURITY_OVERVIEW=1 npx playwright test e2e/desktop-ide-security-ux.spec.ts \
//     -g 'Settings opens' --project=desktop-browser
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect } from '@playwright/test';
import type { ProjectScans } from '../src/lib/api/types/ide-security';

export const OVERVIEW_FIXTURE = join(process.cwd(), 'unit', 'fixtures', 'security-overview.daemon.json');
/** The query the Security page sends on its first load. */
export const OVERVIEW_QUERY = '?include_latest_detail=true';

export function recordedOverview(): ProjectScans {
  return JSON.parse(readFileSync(OVERVIEW_FIXTURE, 'utf8')) as ProjectScans;
}

// Sent only when present (`skip_serializing_if` in otto-security's
// ProjectScans): they depend on the tools installed on the machine, so they are
// neither recorded nor compared.
const OPTIONAL = new Set(['gosec', 'gitleaks', 'govulncheck', 'zap', 'latest_detail']);
const keys = (value: unknown): string[] => Object.keys(value ?? {}).filter(k => !OPTIONAL.has(k)).sort();

/** Records `live` (with temp paths replaced), or fails when it no longer has the recording's shape. */
export function checkOverviewFixture(live: ProjectScans, tempDir: string): void {
  if (process.env.OTTO_E2E_RECORD_SECURITY_OVERVIEW === '1') {
    const kept = Object.fromEntries(Object.entries(live).filter(([k]) => !OPTIONAL.has(k)));
    const text = JSON.stringify(kept, null, 2).split(tempDir).join('/project');
    writeFileSync(OVERVIEW_FIXTURE, text + '\n');
    return;
  }
  const recorded = recordedOverview();
  const hint = `the daemon's security overview changed; re-record ${OVERVIEW_FIXTURE} (see e2e/security-overview-fixture.ts)`;
  expect(keys(live), hint).toEqual(keys(recorded));
  expect(keys(live.settings), hint).toEqual(keys(recorded.settings));
  expect(live.verifier_catalog, hint).toEqual(recorded.verifier_catalog);
}
