// The BLOCKING critical E2E startup & core-flow smoke gate (ci.yml `e2e-gate`):
// runs on every PR and push to main with retries 0 + the flaky check so quick
// iterations verify the app boots cleanly and core workflows work without
// running non-critical specs on every push. All remaining desktop + mobile
// specs run in the separate `e2e-nightly.yml` workflow.
//
// With OTTO_E2E_GATE=1, playwright.config.ts narrows the REAL
// `desktop-browser` (Chromium, 1280×800 shell) and `iphone-portrait` (WebKit)
// projects to these lists — never separate project names, which the specs'
// `info.project.name` guards would skip (S12-301). The gate fails on any
// skipped test and on fewer than GATE_MIN_EXPECTED passes
// (scripts/e2e-flaky-check.mjs --gate); ui/unit/e2eGateSpecs.test.ts rejects
// a gate spec whose project guard excludes its gate project.

/** Critical desktop-*.spec.ts startup & core-flow specs (Chromium, 1 shard). */
export const DESKTOP_GATE_SPECS = [
  'desktop-accounts.spec.ts',
  // Git (G-565): commit card, hunk staging bytes, conflict resolver — ~17 s.
  'desktop-git-commit-card.spec.ts',
  'desktop-git-conflict-resolver.spec.ts',
  'desktop-git-hunk-staging.spec.ts',
  'desktop-session-menu.spec.ts',
  'desktop-shell-reopen.spec.ts',
  'desktop-shell.spec.ts',
  'desktop-threads-clean.spec.ts',
] as const;

/**
 * Route-mocked DB Explorer specs (db-mock, no Docker) the gate adds when a pull
 * request touches the DB UI (scripts/ci-route.py `db_ui`), so a broken Run,
 * error panel, grid or edit flow cannot merge green. Read by scripts/e2e-shard.mjs --db.
 * Only specs measured green belong here (~16 tests, ~10 s at 4 workers).
 */
export const DB_PR_SPECS = [
  'desktop-db-error-panel.spec.ts',
  'desktop-db-grid-keyboard.spec.ts',
  'desktop-db-grid-range.spec.ts',
  'desktop-db-query-open.spec.ts',
] as const;

/** Mobile specs run in `e2e-nightly.yml` (kept empty on PR/main critical CI). */
export const MOBILE_GATE_SPECS: readonly string[] = [] as const;

/** The projects the gate runs a spec on (desktop list / mobile list). */
export const DESKTOP_GATE_PROJECT = 'desktop-browser';
export const MOBILE_GATE_PROJECT = 'iphone-portrait';

/**
 * Floor for the gate's passed-test count: the gate fails when fewer pass, so a
 * spec that silently stops running (a new skip guard, a rename, a describe
 * that never registers) is caught. Re-measure with:
 * `OTTO_E2E_GATE=1 npx playwright test --list --project=desktop-browser`.
 */
export const GATE_MIN_EXPECTED = 10;

/** Exact-file matcher for a Playwright project's `testMatch`. */
export function gateMatcher(files: readonly string[]): RegExp {
  if (files.length === 0) return /(?!)/;
  const esc = files.map((f) => f.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  return new RegExp(`(^|/)(${esc.join('|')})$`);
}
