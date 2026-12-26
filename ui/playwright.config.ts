import { defineConfig, devices } from '@playwright/test';
import { DB_PR_SPECS, DESKTOP_GATE_SPECS, MOBILE_GATE_SPECS, gateMatcher } from './e2e/gate-specs';

// Mobile/tablet E2E suite. Runs the real UI (Vite dev server) against an
// ISOLATED throwaway daemon spun up in global-setup (temp data dir + temp port)
// so tests never touch the user's real sessions/DBs.
//
// SLOT ISOLATION: every port + the auth dir is keyed off OTTO_E2E_SLOT so
// multiple agents can run their own page's suite in parallel without colliding.
// Defaults (slot 0) keep the normal single-run workflow working unchanged.

const SLOT = process.env.OTTO_E2E_SLOT ?? '0';
// Vite 8 rejects a second dev or preview server even on a separate port.
// Leave the normal lock intact for non-slotted local runs.
const SLOT_VITE_ARGS = process.env.OTTO_E2E_SLOT ? ' --bypass-lock' : '';
const PW_PORT = process.env.OTTO_E2E_PW_PORT ?? '5173';
const UI = process.env.OTTO_E2E_UI ?? `http://localhost:${PW_PORT}`;
// With an embed-ui binary the daemon started by global-setup can also
// serve the SPA. Plugin frames then have the same origin as in a browser
// deployment, without adding test servers to the production framing policy.
const EMBEDDED = UI === `http://127.0.0.1:${process.env.OTTO_E2E_PORT ?? '7799'}`;
const STATE = `e2e/.auth-${SLOT}/state.json`;
// CI's blocking functional job (ci.yml `e2e-functional`) sets this: the perf
// specs belong to the perf-gates job (desktop-webkit, scaled budgets), so the
// functional shards skip them instead of re-running wall-clock budgets on Chromium.
const FUNCTIONAL_ONLY = process.env.OTTO_E2E_FUNCTIONAL_ONLY === '1';
// Desktop specs assume the ≥1025px 3-pane shell; most do not self-skip at
// phone/tablet width, so the mobile projects never pick them up.
const MOBILE_IGNORE = /desktop-.*\.spec\.ts/;
// The BLOCKING smoke gate (ci.yml `e2e-gate`) sets OTTO_E2E_GATE=1: the SAME
// `desktop-browser` / `iphone-portrait` projects then match only the
// green-history subset in e2e/gate-specs.ts. Same project names on purpose —
// specs guard on `info.project.name`, so a gate under its own project name
// self-skipped ~90 tests and passed vacuously (S12-301). The gate step also
// fails on any skipped test or an `expected` count below GATE_MIN_EXPECTED
// (scripts/e2e-flaky-check.mjs --gate).
const GATE = process.env.OTTO_E2E_GATE === '1';
// CI shards can serve a prebuilt `ui/dist` with `vite preview` instead of
// cold-crawling thousands of source modules with `vite` dev server.
const PREVIEW = process.env.OTTO_E2E_PREVIEW === '1';

export default defineConfig({
  testDir: './e2e',
  globalSetup: './e2e/global-setup.ts',
  globalTeardown: './e2e/global-teardown.ts',
  timeout: 45_000,
  expect: { timeout: process.env.CI ? 20_000 : 10_000 },
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  // No retries anywhere: a retry turns a real flake into a silent pass. CI also
  // fails on any `flaky` count in the JSON report (scripts/e2e-flaky-check.mjs)
  // in case a spec opts back into retries via test.describe.configure.
  retries: 0,
  workers: 4,
  reporter: [
    ['list'],
    ['html', { open: 'never', outputFolder: `e2e/.report-${SLOT}` }],
    // Machine-readable summary for CI's flaky-count gate (outside the html
    // folder, which the html reporter wipes on start).
    ['json', { outputFile: `e2e/.results-${SLOT}.json` }],
  ],
  use: {
    baseURL: UI,
    storageState: STATE,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  webServer: EMBEDDED ? undefined : {
    command: PREVIEW
      ? `npx vite preview --port ${PW_PORT} --strictPort --host 127.0.0.1${SLOT_VITE_ARGS}`
      : `npm run dev -- --port ${PW_PORT} --strictPort${SLOT_VITE_ARGS}`,
    url: UI,
    reuseExistingServer: !process.env.CI,
    timeout: 90_000,
  },
  projects: [
    {
      name: 'iphone-portrait',
      testIgnore: MOBILE_IGNORE,
      testMatch: GATE ? gateMatcher(MOBILE_GATE_SPECS) : undefined,
      use: { ...devices['iPhone 14 Pro Max'], storageState: STATE },
    },
    { name: 'iphone-landscape', testIgnore: MOBILE_IGNORE, use: { ...devices['iPhone 14 Pro Max landscape'], storageState: STATE } },
    { name: 'ipad-portrait', testIgnore: MOBILE_IGNORE, use: { ...devices['iPad Pro 11'], storageState: STATE } },
    { name: 'ipad-landscape', testIgnore: MOBILE_IGNORE, use: { ...devices['iPad Pro 11 landscape'], storageState: STATE } },
    { name: 'iphone-se', testIgnore: MOBILE_IGNORE, use: { ...devices['iPhone SE'], storageState: STATE } },
    // Android Chrome exercises touch layout on Chromium as well as iPhone/iPad WebKit.
    { name: 'android-phone', testIgnore: MOBILE_IGNORE, use: { ...devices['Pixel 7'], storageState: STATE } },
    { name: 'android-phone-landscape', testIgnore: MOBILE_IGNORE, use: { ...devices['Pixel 7 landscape'], storageState: STATE } },
    { name: 'android-tablet-portrait', testIgnore: MOBILE_IGNORE, use: { ...devices['Galaxy Tab S4'], storageState: STATE } },
    { name: 'android-tablet-landscape', testIgnore: MOBILE_IGNORE, use: { ...devices['Galaxy Tab S4 landscape'], storageState: STATE } },
    // Desktop browser exercises the ≥1025px 3-pane shell (the
    // remote-desktop path). testMatch restricts it to the desktop-* spec so the
    // mobile specs don't run at desktop width.
    {
      name: 'desktop-browser',
      testMatch: GATE ? gateMatcher([...DESKTOP_GATE_SPECS, ...DB_PR_SPECS]) : /desktop-.*\.spec\.ts/,
      testIgnore: FUNCTIONAL_ONLY ? /desktop-.*perf.*\.spec\.ts/ : undefined,
      use: { ...devices['Desktop Chrome'], viewport: { width: 1280, height: 800 }, storageState: STATE },
    },
    // Desktop WEBKIT: IDE security, the perf gates and terminal parking regression on the engine closest to
    // the app's WKWebView, where style/layout/paint dominate (r3-10-02).
    // `npx playwright test --project=desktop-webkit`. Chromium-only probes
    // (long tasks, CDP heap) skip themselves here; see e2e/perf.ts.
    {
      name: 'desktop-webkit',
      testMatch: /desktop-(?:.*perf.*|db-query-open|db-grid-range|ide-mockups|ide-picker-reopen|ide-tree-changes|ide-phone-report|ide-tidy-preview|report-dates|security-multiroot-switch|security-failed-report-scope|security-root-reconcile|security-root-interrupt|security-workspace-scope|ticket-pr-states|security-sec17-selection|factory-run|factory-run-history|threads-(?:factory|mcp-reload|files|history-return|client|reading|provider-switch|sync)|companion-budget|side-resize|help|help-discoverability|help-journeys|browser-files|browser-pages|browser-local-file-a11y|review-cross-surface|provenance-import|ticket-pr-stale-status|connection-targets|ci-edit|k8s-kubeconfig|factory|factory-setup|factory-real|forge-repo-states|i9-trail-offline|idle-prefetch|navigation-typing|security-sec7-final|security-sec17-history-states|security-sec18-final|home-height|home-briefing|home-timeline|home-integrated|workspace-tasks-b12|resume-b345|story-links|report-entry|settings-links|action-receipts|receipt-retry|security-sec10-trace-order|security-sec23|jenkins-receipt-recovery|review-routine-cost|review-lifecycle-map|review-bulk-concurrency|review-surface-alignment|security-sec9|security-sec45|security-sec67|security-sec810|security-sec1112|security-sec1314|security-sec1516|security-sec1718|security-u6|security-r23|security-r4|security-r5|entry-access|ux-cloud|f12-e9-data|daily-journey-evidence|daily-route-parity|ide-draft-continuity|load-recovery|phone-menus|review-counts-parity|fix-suggestion-lifecycle|forge-repo-selection|jira-followup-inert|ticket-pr-sync|review-trail-return|i9-return-lifecycle|review-build-back|remote-reopen|remote-interruption|mcp-code-mode|agent-ui-control|mcp-two-tabs|annotation-reopen|review-changed-reason|first-project-keyboard|first-session-keyboard|security-sec17-relaunch|companion-resume|companion-two-views|tray-late-read|jira-dev-retry|pr-status-refresh|thread-switch-draft|saved-freshness-switch|lint-import-accounting|import-explain|view-versions|workflow-recording|workflow-investigation|runtime-scope|memory-review|threads-working-set|dense-toolbars|layout-continuity|appearance-continuity|recent-performance|jenkins-saved-report|db-blob-json|artifact-search|idle-work|view-retention|edit-overlap|agent-checkpoints|attention-queue|session-identity|home-recent|git-branch-base|git-pane-width|git-commit-notice|api-review-ownership|api-response-copy|git-header-verbs|work-log|connection-selection|selection-inspector|unattended-budget|build-return|handoff-preview|shell-background|remote-pane|remote-client|remote-workspace-labels|remote-computers|terminal-park-redraw|terminal-links|terminal-bidi-selection|terminal-path-links|textarea-resize|form-pickers|ide-security-(?:ux|scale|policy|review-task|globs)|agents-inbox|mcp-connection-help|workspace-first-use|session-lookup)\.spec\.ts/,
      // No service worker: once sw.js claims the page, WebKit's fetches go
      // through it and `page.route` mocks (most perf fixtures) never fire.
      use: {
        ...devices['Desktop Safari'],
        viewport: { width: 1280, height: 800 },
        storageState: STATE,
        serviceWorkers: 'block',
      },
    },
  ],
});
