import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types/ide-security.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import {
  buildScannedScopeSummary,
  countActiveSecondaryFilters,
  engineLabel,
  filterFindings,
  groupFindings,
  summarizeFindings,
  traceLocation,
  type SecurityFilterState,
} from '../src/modules/ide/security/securityViewModel.ts';

const snippetMod = loadSource(
  new URL('../src/modules/ide/security/securitySnippet.ts', import.meta.url),
  { '../../../lib/api/client': { api: {} } },
  {},
  { relative: true },
);
const {
  buildSnippetFileUrl,
  clearSnippetCache,
  extractFindingSnippet,
  findManifestLine,
  loadFindingSnippet,
  maskSecretLine,
} = snippetMod;

function makeFinding(overrides: Partial<SecurityFinding> = {}): SecurityFinding {
  return {
    fingerprint: overrides.fingerprint ?? `fp-${Math.random().toString(36).slice(2)}`,
    engine: 'trivy',
    check: 'vulnerability',
    severity: 'high',
    root: '/work/go_utilities',
    path: 'go.mod',
    line: null,
    rule: 'CVE-2025-66630',
    title: 'HTTP request smuggling in fiber',
    description: 'Vulnerable version of fiber allows smuggling.',
    fix: 'Upgrade github.com/gofiber/fiber/v2 to v2.52.11',
    cve_ids: ['CVE-2025-66630'],
    cwe_ids: ['CWE-444'],
    package_name: 'github.com/gofiber/fiber/v2',
    installed_version: 'v2.52.10',
    fixed_version: 'v2.52.11',
    references: ['https://nvd.nist.gov/vuln/detail/CVE-2025-66630', 'javascript:alert(1)'],
    relevance: 'applicable',
    ...overrides,
  };
}

function defaultFilters(overrides: Partial<SecurityFilterState> = {}): SecurityFilterState {
  return {
    severity: 'all',
    checkFilter: 'all',
    engineFilter: 'all',
    repoFilter: 'all',
    relevanceFilter: 'actionable',
    search: '',
    showSuppressed: false,
    ...overrides,
  };
}

test('groupFindings collapses multi-repo duplicate CVEs into one card with Found in summary', () => {
  const repos = [
    '/work/go_utilities',
    '/work/go_casino_kit',
    '/work/go_bonus',
    '/work/go_deposit',
    '/work/go_wallet',
  ];
  const findings = repos.map((root, idx) =>
    makeFinding({ fingerprint: `fp-${idx}`, root, path: 'go.mod' }),
  );
  // Add a second location in go_utilities so it sorts first by count.
  findings.push(makeFinding({ fingerprint: 'fp-extra', root: '/work/go_utilities', path: 'tools/go.mod' }));

  const groups = groupFindings(findings, 'issue');
  assert.equal(groups.length, 1);
  assert.equal(groups[0].title, 'CVE-2025-66630');
  assert.equal(groups[0].findings.length, 6);
  assert.equal(groups[0].repos.length, 5);
  assert.match(groups[0].repoSummary, /^Found in go_utilities, go_bonus, and 3 more… \(5 repos, 6 locations\)$/);
  // Unsafe javascript: reference URL is stripped; only https/http survives.
  assert.deepEqual(groups[0].references, ['https://nvd.nist.gov/vuln/detail/CVE-2025-66630']);
});

test('groupFindings supports issue, cve, cwe, package, repo, and flat grouping modes', () => {
  const findings: SecurityFinding[] = [
    makeFinding({
      fingerprint: 'a',
      root: '/work/go_utilities',
      rule: 'CVE-2025-1001',
      cve_ids: ['CVE-2025-1001'],
      cwe_ids: ['CWE-338'],
      package_name: 'github.com/gofiber/fiber/v2',
      severity: 'critical',
    }),
    makeFinding({
      fingerprint: 'b',
      root: '/work/go_casino_kit',
      rule: 'CVE-2025-1002',
      cve_ids: ['CVE-2025-1002'],
      cwe_ids: ['CWE-338'],
      package_name: 'github.com/gofiber/fiber/v2',
      severity: 'high',
    }),
    makeFinding({
      fingerprint: 'c',
      root: '/work/go_utilities',
      engine: 'opengrep',
      check: 'sast',
      rule: 'go.lang.security.weak-rand',
      cve_ids: [],
      cwe_ids: ['CWE-338'],
      package_name: null,
      severity: 'medium',
      path: 'internal/rand.go',
      line: 18,
    }),
  ];

  assert.equal(groupFindings(findings, 'issue').length, 3);
  assert.equal(groupFindings(findings, 'cve').length, 3);
  assert.equal(groupFindings(findings, 'cwe').length, 1);
  assert.equal(groupFindings(findings, 'cwe')[0].title, 'CWE-338');

  const byPkg = groupFindings(findings, 'package');
  assert.equal(byPkg.length, 2);
  assert.equal(byPkg[0].title, 'github.com/gofiber/fiber/v2');
  assert.equal(byPkg[0].findings.length, 2);

  const byRepo = groupFindings(findings, 'repo');
  assert.equal(byRepo.length, 2);
  assert.equal(byRepo[0].title, 'go_utilities');
  assert.equal(byRepo[0].findings.length, 2);

  const flat = groupFindings(findings, 'flat');
  assert.equal(flat.length, 3);
});

test('filterFindings hides runtime_mitigated and low_confidence by default and supports multi-facet search', () => {
  const actionable = makeFinding({
    fingerprint: 'act-1',
    severity: 'critical',
    engine: 'trivy',
    check: 'vulnerability',
    root: '/work/go_utilities',
    cve_ids: ['CVE-2025-66630'],
    cwe_ids: ['CWE-444'],
    package_name: 'github.com/gofiber/fiber/v2',
    relevance: 'applicable',
  });
  const mitigated = makeFinding({
    fingerprint: 'mit-1',
    severity: 'low',
    original_severity: 'critical',
    engine: 'trivy',
    check: 'vulnerability',
    root: '/work/go_casino_kit',
    rule: 'CVE-2024-99999',
    cve_ids: ['CVE-2024-99999'],
    package_name: 'stdlib',
    relevance: 'runtime_mitigated',
    mitigation_reason: 'Mitigated by Go 1.27 (advisory affects Go < 1.24)',
  });
  const lowConf = makeFinding({
    fingerprint: 'lc-1',
    severity: 'medium',
    engine: 'opengrep',
    check: 'sast',
    root: '/work/go_utilities',
    rule: 'go.test.sql-concat',
    cve_ids: [],
    cwe_ids: ['CWE-89'],
    package_name: null,
    path: 'internal/dao_test.go',
    line: 42,
    relevance: 'low_confidence',
  });
  const suppressed = makeFinding({
    fingerprint: 'sup-1',
    severity: 'high',
    engine: 'opengrep',
    check: 'sast',
    root: '/work/go_utilities',
    rule: 'go.lang.hardcoded-ip',
    cve_ids: [],
    package_name: null,
    relevance: 'applicable',
  });

  const all = [actionable, mitigated, lowConf, suppressed];
  const suppressions = { 'sup-1': 'intentional localhost bind' };

  // Default: hides runtime_mitigated, low_confidence, and suppressed.
  const defaultOut = filterFindings(all, suppressions, defaultFilters());
  assert.deepEqual(defaultOut.map((f) => f.fingerprint), ['act-1']);
  assert.equal(countActiveSecondaryFilters(defaultFilters()), 0);

  // Reveal all relevance buckets.
  const allRel = filterFindings(all, suppressions, defaultFilters({ relevanceFilter: 'all' }));
  assert.deepEqual(allRel.map((f) => f.fingerprint), ['act-1', 'mit-1', 'lc-1']);

  // Only runtime_mitigated.
  const onlyMit = filterFindings(all, suppressions, defaultFilters({ relevanceFilter: 'runtime_mitigated' }));
  assert.deepEqual(onlyMit.map((f) => f.fingerprint), ['mit-1']);

  // Search by CWE + engine + repo.
  const cweSearch = filterFindings(all, suppressions, defaultFilters({
    relevanceFilter: 'all',
    search: 'CWE-89 dao_test',
    engineFilter: 'opengrep',
    checkFilter: 'sast',
    repoFilter: '/work/go_utilities',
  }));
  assert.deepEqual(cweSearch.map((f) => f.fingerprint), ['lc-1']);

  // Show suppressed reveals sup-1.
  const withSup = filterFindings(all, suppressions, defaultFilters({ showSuppressed: true }));
  assert.deepEqual(withSup.map((f) => f.fingerprint), ['act-1', 'sup-1']);
  assert.equal(countActiveSecondaryFilters(defaultFilters({ showSuppressed: true, engineFilter: 'opengrep' })), 2);
});

test('buildScannedScopeSummary and summarizeFindings report explicit vs historical scope and scanner counts', () => {
  const baseScan: SecurityScanSummary = {
    id: 'scan-1',
    status: 'completed',
    created_at: '2026-12-01T10:00:00Z',
    started_at: '2026-12-01T10:00:01Z',
    finished_at: '2026-12-01T10:00:10Z',
    engine: null,
    metrics: null,
    error: null,
    count: 2,
    engines: [
      {
        name: 'trivy',
        version: { version: '0.60.0', updated_at: '2026-12-01T00:00:00Z', checked_at: '2026-12-01T00:00:00Z' },
        metrics: { wall_ms: 1200, peak_cpu_percent: 20, peak_rss_bytes: 1024 },
        mode: 'full',
      },
      {
        name: 'opengrep',
        version: { version: '1.0.0', updated_at: '2026-12-01T00:00:00Z', checked_at: '2026-12-01T00:00:00Z' },
        metrics: { wall_ms: 800, peak_cpu_percent: 15, peak_rss_bytes: 1024 },
        mode: 'full',
      },
    ],
    trigger: 'manual',
    skipped: [],
    scanned_roots: ['/work/go_utilities', '/work/go_casino_kit'],
  };
  const detail: SecurityScanDetail = {
    scan: baseScan,
    findings: [
      makeFinding({ fingerprint: 'f1', root: '/work/go_utilities', engine: 'trivy', severity: 'critical' }),
      makeFinding({ fingerprint: 'f2', root: '/work/go_utilities', engine: 'trivy', severity: 'low', relevance: 'runtime_mitigated' }),
    ],
    annotations: { existing: [], baseline: [], suppressions: {} },
  };

  const scope = buildScannedScopeSummary(detail, ['/work/go_utilities', '/work/go_casino_kit', '/work/go_bonus']);
  assert.ok(scope);
  assert.equal(scope.explicit, true);
  assert.equal(scope.headline, 'Scanned 2 of 3 repos');
  assert.equal(scope.repos.length, 2);
  assert.equal(scope.repos[0].name, 'go_utilities');
  assert.equal(scope.repos[0].count, 2);
  assert.equal(scope.repos[1].name, 'go_casino_kit');
  assert.equal(scope.repos[1].count, 0);

  // A replaced folder can leave the project count unchanged.
  const changed = buildScannedScopeSummary(detail, ['/work/go_utilities', '/work/replacement']);
  assert.equal(changed?.headline, 'Report covers 2 repos · 1 unavailable');
  assert.deepEqual([...(changed?.unavailable ?? [])], ['/work/go_casino_kit']);
  const reordered = buildScannedScopeSummary(detail, ['/work/go_casino_kit', '/work/go_utilities']);
  assert.equal(reordered?.headline, 'Scanned all 2 repos');
  assert.equal(reordered?.unavailable.size, 0);

  // Older historical scan with no scanned_roots infers repos from findings.
  const legacyScope = buildScannedScopeSummary(
    { ...detail, scan: { ...baseScan, scanned_roots: [] } },
    ['/work/go_utilities', '/work/go_casino_kit'],
  );
  assert.ok(legacyScope);
  assert.equal(legacyScope.explicit, false);
  assert.equal(legacyScope.headline, 'Findings across 1 repo');

  // Summarize findings includes Opengrep with 0 count since it ran.
  const sum = summarizeFindings(detail, false, 'actionable');
  assert.equal(sum.actionableCount, 1);
  assert.equal(sum.mitigatedCount, 1);
  assert.equal(sum.hiddenByRelevanceCount, 1);
  assert.equal(sum.bySeverity.critical, 1);
  assert.deepEqual(sum.byEngine, [
    { engine: 'trivy', label: 'Trivy', count: 1 },
    { engine: 'opengrep', label: 'Opengrep', count: 0 },
  ]);
});

test('securitySnippet infers manifest line in go.mod when line is null, extracts context, masks secrets, and caches reads', async () => {
  clearSnippetCache();
  const goModLines = [
    'module bitbucket.org/gamescale-rnd/go_utilities',
    '',
    'go 1.24.0',
    '',
    'require (',
    '\tgithub.com/gofiber/fiber/v2 v2.52.10',
    '\tgithub.com/stretchr/testify v1.9.0',
    ')',
  ];

  assert.equal(findManifestLine(goModLines, 'github.com/gofiber/fiber/v2'), 6);

  const depFinding = makeFinding({
    root: '/work/go_utilities',
    path: 'go.mod',
    line: null,
    package_name: 'github.com/gofiber/fiber/v2',
  });
  assert.equal(
    buildSnippetFileUrl(depFinding),
    '/ide/fs/file?kind=local&root=%2Fwork%2Fgo_utilities&path=%2Fwork%2Fgo_utilities%2Fgo.mod',
  );

  let reads = 0;
  const fetcher = async () => {
    reads += 1;
    return { content: goModLines.join('\n') };
  };
  const first = await loadFindingSnippet(depFinding, { contextRadius: 2, fetcher });
  const second = await loadFindingSnippet(depFinding, { contextRadius: 2, fetcher });
  assert.equal(reads, 1); // cached across findings in the same go.mod
  assert.equal(first.inferredLine, true);
  assert.equal(first.highlightStart, 6);
  assert.deepEqual(Array.from(first.lines, (l: { lineNumber: number }) => l.lineNumber), [4, 5, 6, 7, 8]);
  assert.equal(first.lines.find((l: { lineNumber: number; highlighted?: boolean }) => l.lineNumber === 6)?.highlighted, true);
  assert.equal(second.highlightStart, 6);

  // Secret line masking hides credentials by default and reveals only on opt-in.
  const secretLines = [
    'package config',
    'const AWS_SECRET_KEY = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"',
    'const REGION = "eu-west-1"',
  ];
  assert.equal(maskSecretLine('AWS_SECRET_KEY = "super-secret-value"'), 'AWS_SECRET_KEY = "••••••••"');

  const masked = extractFindingSnippet(
    secretLines,
    { line: 2, end_line: 2, package_name: null, check: 'secret' },
    { contextRadius: 1, revealSecret: false },
  );
  assert.equal(masked.isSecret, true);
  const hitMasked = masked.lines.find((l: { lineNumber: number; redacted?: boolean; text: string }) => l.lineNumber === 2);
  assert.ok(hitMasked?.redacted);
  assert.equal(hitMasked?.text.includes('EXAMPLEKEY'), false);

  const revealed = extractFindingSnippet(
    secretLines,
    { line: 2, end_line: 2, package_name: null, check: 'secret' },
    { contextRadius: 1, revealSecret: true },
  );
  assert.equal(revealed.lines.find((l: { lineNumber: number; text: string }) => l.lineNumber === 2)?.text.includes('EXAMPLEKEY'), true);
});

test('IdePage routes Security via #/ide/security and IdeSecurityPage polls live scans at 1200ms', () => {
  const routes: string[] = [];
  const ideHandlers = componentFunctions(
    new URL('../src/modules/ide/IdePage.svelte', import.meta.url),
    ['isIdeSecurityRoute', 'openSecurityView', 'closeSecurityView'],
    { URLSearchParams, router: { go: (path: string) => routes.push(path) } },
  );
  assert.equal(ideHandlers.isIdeSecurityRoute(['ide']), false);
  assert.equal(ideHandlers.isIdeSecurityRoute(['ide', 'security']), true);
  assert.equal(ideHandlers.isIdeSecurityRoute(['ide', 'security', 'scan-1']), true);
  assert.equal(ideHandlers.isIdeSecurityRoute(['ide?view=security']), true);
  assert.equal(ideHandlers.isIdeSecurityRoute(['agents']), false);

  ideHandlers.openSecurityView();
  ideHandlers.closeSecurityView();
  assert.deepEqual(routes, ['ide/security', 'ide']);

  // scanPollMs polls at 1200ms when active scan reports live progress, and handles scoped scan requests.
  const posts: Array<{ path: string; body?: unknown }> = [];
  const secHandlers = componentFunctions(
    new URL('../src/modules/ide/security/IdeSecurityPage.svelte', import.meta.url),
    ['scanPollMs', 'handleScopeSelect', 'scanNow'],
    {
      base: '/security', acting: false, invalidScope: false,
      active: { id: 'live-1', status: 'running', progress: { stage: 'scanning', elapsed_ms: 500 } },
      selectedScanRoots: null,
      customScopeOpen: false,
      validSelectedRoots: ['/work/go_utilities'],
      activeProjectRoots: ['/work/go_utilities', '/work/go_casino_kit'],
      projectRoots: ['/work/go_utilities', '/work/go_casino_kit'],
      async action(run: () => Promise<void>) { await run(); },
      async refresh() {},
      api: {
        async post(path: string, body?: unknown) {
          posts.push({ path, body });
          return { id: 'scan-scoped' };
        },
      },
    },
  );
  assert.equal(secHandlers.scanPollMs(), 1200);
  secHandlers.scanNow();
  assert.equal(posts.length, 0);
  secHandlers.active = null;
  secHandlers.invalidScope = true;
  secHandlers.scanNow();
  assert.equal(posts.length, 0);
  secHandlers.invalidScope = false;
  secHandlers.scanNow();
  assert.equal(posts.length, 1);
  assert.equal(posts[0].path, '/security/scans');
  assert.deepEqual(JSON.parse(JSON.stringify(posts[0].body)), { roots: ['/work/go_utilities'] });

  secHandlers.handleScopeSelect('__all__');
  assert.equal(secHandlers.selectedScanRoots, null);
  assert.equal(secHandlers.customScopeOpen, false);

  // scanDetailChanged detects live progress increments so detail refreshes on each live poll.
  const { scanDetailChanged } = loadSource(
    new URL('../src/modules/ide/security/projectSecurityData.ts', import.meta.url),
    { '../../../lib/api/client': { api: {} } },
    {},
    { relative: true },
  );
  const liveBase: SecurityScanSummary = {
    id: 'live-1',
    status: 'running',
    created_at: '2026-12-01T10:00:00Z',
    started_at: '2026-12-01T10:00:01Z',
    finished_at: null,
    engine: null,
    metrics: null,
    error: null,
    count: 2,
    engines: [],
    trigger: 'manual',
    skipped: [],
    progress: {
      stage: 'scanning',
      message: 'Scanning go_utilities',
      total_steps: 10,
      completed_steps: 2,
      roots_total: 5,
      roots_completed: 1,
      findings_so_far: 2,
      by_severity: { critical: 0, high: 2, medium: 0, low: 0, unknown: 0 },
      elapsed_ms: 1200,
    },
  };
  const liveNext: SecurityScanSummary = {
    ...liveBase,
    count: 5,
    progress: { ...liveBase.progress!, completed_steps: 3, findings_so_far: 5, elapsed_ms: 2400 },
  };
  assert.equal(scanDetailChanged(liveBase, liveNext), true);
});

test('securityUiState preserves filters, selected scan, settings, and scope per project across unmount/remount', () => {
  const mod = loadSource(
    new URL('../src/modules/ide/security/projectSecurity.svelte.ts', import.meta.url),
    {},
  );
  mod.resetSecurityUiStateForTests();

  const initial = mod.getSecurityUiState('proj-a');
  assert.equal(initial.relevanceFilter, 'actionable');
  assert.equal(initial.groupBy, 'issue');
  assert.equal(initial.selected, '');

  mod.setSecurityUiState('proj-a', {
    selected: 'scan-42',
    showSettings: true,
    severity: 'critical',
    checkFilter: 'sast',
    engineFilter: 'opengrep',
    repoFilter: '/work/go_utilities',
    relevanceFilter: 'all',
    groupBy: 'package',
    search: 'CVE-2025',
    showSuppressed: true,
    selectedScanRoots: ['/work/go_utilities'],
  });
  mod.setSecurityUiState('proj-b', {
    selected: 'scan-7',
    groupBy: 'repo',
  });

  const restoredA = mod.getSecurityUiState('proj-a');
  assert.equal(restoredA.selected, 'scan-42');
  assert.equal(restoredA.showSettings, true);
  assert.equal(restoredA.severity, 'critical');
  assert.equal(restoredA.checkFilter, 'sast');
  assert.equal(restoredA.engineFilter, 'opengrep');
  assert.equal(restoredA.repoFilter, '/work/go_utilities');
  assert.equal(restoredA.relevanceFilter, 'all');
  assert.equal(restoredA.groupBy, 'package');
  assert.equal(restoredA.search, 'CVE-2025');
  assert.equal(restoredA.showSuppressed, true);
  assert.deepEqual(Array.from(restoredA.selectedScanRoots), ['/work/go_utilities']);

  assert.equal(initial.reachFilter, 'all');
  mod.setSecurityUiState('proj-a', { reachFilter: 'needs_review' });
  assert.equal(mod.getSecurityUiState('proj-a').reachFilter, 'all');
  mod.setSecurityUiState('proj-a', { reachFilter: 'called', checkFilter: 'secret' });
  assert.equal(mod.getSecurityUiState('proj-a').reachFilter, 'all');
  mod.setSecurityUiState('proj-a', { reachFilter: 'called', checkFilter: 'vulnerability' });
  assert.equal(mod.getSecurityUiState('proj-a').reachFilter, 'called');

  const restoredB = mod.getSecurityUiState('proj-b');
  assert.equal(restoredB.selected, 'scan-7');
  assert.equal(restoredB.groupBy, 'repo');
  assert.equal(restoredB.relevanceFilter, 'actionable');
});

test('engineLabel formats gosec/gitleaks/govulncheck/cloudflare and Edge posture + AI Audit handlers wire end-to-end', async () => {
  assert.equal(engineLabel('gosec'), 'gosec');
  assert.equal(engineLabel('gitleaks'), 'Gitleaks');
  assert.equal(engineLabel('govulncheck'), 'govulncheck');
  assert.equal(engineLabel('cloudflare'), 'Cloudflare');

  const cloudflareDescriptor = {
    id: 'cloudflare',
    name: 'Cloudflare',
    resource_label: 'Zone ID',
    resource_placeholder: '0123456789abcdef0123456789abcdef',
    account_label: 'Account ID',
    token_label: 'Read-only API token',
    token_hint: 'Zone:Read, DNS:Read, Firewall Services:Read',
    capabilities: ['tls', 'waf', 'dns', 'firewall_events'],
  };
  const apiCalls: Array<{ method: string; path: string; body?: unknown }> = [];
  const auditDoneIds: string[] = [];
  const confirmCalls: Array<{ message: string; opts?: { danger?: boolean; confirmLabel?: string } }> = [];

  const edgeHandlers = componentFunctions(
    new URL('../src/modules/ide/security/SecurityEdgePosturePanel.svelte', import.meta.url),
    ['syncFormForProvider', 'loadEdge', 'handleProviderChange', 'saveProvider', 'runEdgeAudit', 'removeProvider'],
    {
      base: '/ide/projects/p1/security',
      alive: true,
      edge: null,
      loading: true,
      loadError: '',
      actionError: '',
      notice: '',
      busy: null,
      selectedProvider: '',
      selectedDescriptor: cloudflareDescriptor,
      configured: null,
      resourceId: '',
      label: '',
      accountId: '',
      apiToken: '',
      loadErrorText: (e: unknown) => String(e),
      onAuditDone: async (scanId: string) => { auditDoneIds.push(scanId); },
      confirmer: {
        async ask(message: string, opts?: { danger?: boolean; confirmLabel?: string }) {
          confirmCalls.push({ message, opts });
          return true;
        },
      },
      api: {
        async get(path: string) {
          apiCalls.push({ method: 'GET', path });
          return { providers: [], supported: [cloudflareDescriptor] };
        },
        async put(path: string, body: unknown) {
          apiCalls.push({ method: 'PUT', path, body });
          return {
            provider: 'cloudflare',
            resource_id: '0123456789abcdef0123456789abcdef',
            label: 'example.com',
            account_id: 'acct-1',
            has_token: true,
            updated_at: '2026-12-01T12:00:00Z',
          };
        },
        async post(path: string) {
          apiCalls.push({ method: 'POST', path });
          return { provider: 'cloudflare', scan_id: 'edge-scan-1', findings_count: 2 };
        },
        async del(path: string) {
          apiCalls.push({ method: 'DELETE', path });
        },
      },
    },
  );

  await edgeHandlers.loadEdge();
  assert.equal(apiCalls[0].method, 'GET');
  assert.equal(apiCalls[0].path, '/ide/projects/p1/security/edge');
  assert.equal(edgeHandlers.selectedProvider, 'cloudflare');
  assert.equal(edgeHandlers.loading, false);

  edgeHandlers.resourceId = '0123456789abcdef0123456789abcdef';
  edgeHandlers.label = 'example.com';
  edgeHandlers.accountId = 'acct-1';
  edgeHandlers.apiToken = 'cf_secret_token';
  await edgeHandlers.saveProvider();
  assert.equal(apiCalls[1].method, 'PUT');
  assert.equal(apiCalls[1].path, '/ide/projects/p1/security/edge/cloudflare');
  assert.deepEqual(JSON.parse(JSON.stringify(apiCalls[1].body)), {
    resource_id: '0123456789abcdef0123456789abcdef',
    label: 'example.com',
    account_id: 'acct-1',
    api_token: 'cf_secret_token',
  });
  assert.equal(edgeHandlers.apiToken, '');
  assert.equal(edgeHandlers.edge.providers.length, 1);

  edgeHandlers.configured = edgeHandlers.edge.providers[0];
  await edgeHandlers.runEdgeAudit();
  assert.equal(apiCalls[2].method, 'POST');
  assert.equal(apiCalls[2].path, '/ide/projects/p1/security/edge/cloudflare/audit');
  assert.deepEqual(auditDoneIds, ['edge-scan-1']);

  await edgeHandlers.removeProvider();
  assert.equal(confirmCalls.length, 1);
  assert.equal(confirmCalls[0].opts?.danger, true);
  assert.equal(apiCalls[3].method, 'DELETE');
  assert.equal(apiCalls[3].path, '/ide/projects/p1/security/edge/cloudflare');
  assert.equal(edgeHandlers.edge.providers.length, 0);

  // IdeSecurityPage ⋯ menu exposes report exports, route discovery, and defensive security audit when onAudit is passed.
  let auditClicks = 0;
  const exportedFormats: string[] = [];
  const secMenu = componentFunctions(
    new URL('../src/modules/ide/security/IdeSecurityPage.svelte', import.meta.url),
    ['securityMore'],
    {
      detail: { scan: { id: 's1', status: 'completed' } },
      overview: { baseline: null },
      acting: false,
      showRoutes: false,
      passiveRunReady: false,
      passiveLoading: false,
      active: null,
      importInput: null,
      exportSarif() {},
      exportReport(fmt: string) { exportedFormats.push(fmt); },
      selectBaseline() {},
      runActiveDast() {},
      onAudit: () => { auditClicks += 1; },
    },
  );
  const moreItems = secMenu.securityMore();
  const mdItem = moreItems.find((item: { label: string }) => item.label === 'Export report (Markdown)');
  const jsonItem = moreItems.find((item: { label: string }) => item.label === 'Export report (JSON)');
  const routesItem = moreItems.find((item: { label: string }) => item.label === 'Discover API routes / OpenAPI');
  assert.ok(mdItem);
  assert.ok(jsonItem);
  assert.ok(routesItem);
  mdItem.action();
  jsonItem.action();
  assert.deepEqual(exportedFormats, ['markdown', 'json']);
  const auditItem = moreItems.find((item: { label: string }) => item.label === 'Run defensive security audit (Thread)…');
  assert.ok(auditItem);
  auditItem.action();
  assert.equal(auditClicks, 1);

  // summarizeFindings reports byCheck counts prioritizing Source analysis first.
  const checkSummary = summarizeFindings(
    {
      scan: {
        id: 's-checks',
        status: 'completed',
        created_at: '2026-12-02T12:00:00Z',
        started_at: null,
        finished_at: null,
        engine: null,
        metrics: null,
        error: null,
        count: 3,
        engines: [],
        trigger: 'manual',
        skipped: [],
      } as SecurityScanSummary,
      findings: [
        makeFinding({ fingerprint: 'c1', check: 'vulnerability', engine: 'trivy' }),
        makeFinding({ fingerprint: 'c2', check: 'sast', engine: 'gosec' }),
        makeFinding({ fingerprint: 'c3', check: 'secret', engine: 'gitleaks' }),
      ],
      annotations: { existing: [], baseline: [], suppressions: {} },
    } as SecurityScanDetail,
    false,
    'actionable',
  );
  assert.deepEqual(
    checkSummary.byCheck.map((item) => [item.check, item.count]),
    [['sast', 1], ['vulnerability', 1], ['secret', 1]],
  );

  // IdePage launchSecurityAudit closes Security, pre-fills security-audit prompt, opens panel, focuses composer.
  const routes: string[] = [];
  const toggled: boolean[] = [];
  let focused = 0;
  const ideAgent = {
    composerText: '',
    togglePanel(open: boolean) { toggled.push(open); },
  };
  const idePage = componentFunctions(
    new URL('../src/modules/ide/IdePage.svelte', import.meta.url),
    ['closeSecurityView', 'launchSecurityAudit'],
    {
      router: { go: (path: string) => routes.push(path) },
      ide: {
        activeProject: { name: 'Casino Platform' },
        target: { root: '/work/go_wallet' },
        projectRoots: [{ path: '/work/go_wallet' }, { path: '/work/go_deposit' }],
      },
      ideBasename: (p: string) => p.split('/').pop() ?? p,
      ideAgent,
      focusAgentComposer: () => { focused += 1; },
    },
  );
  idePage.launchSecurityAudit();
  assert.deepEqual(routes, ['ide']);
  assert.deepEqual(toggled, [true]);
  assert.equal(focused, 1);
  assert.match(ideAgent.composerText, /security-audit/);
  assert.match(ideAgent.composerText, /OWASP/);
  assert.match(ideAgent.composerText, /IDOR/);
  assert.match(ideAgent.composerText, /Cloudflare/);
  assert.match(ideAgent.composerText, /read-only/i);
  assert.match(ideAgent.composerText, /\/work\/go_wallet/);
  assert.match(ideAgent.composerText, /\/work\/go_deposit/);
});

test('reachability filters individual occurrences and keeps lower-priority findings actionable', () => {
  const legacy = makeFinding();
  const called = makeFinding({ reachability: { state: 'called', steps: [{ symbol: 'example.Palette' }], truncated: false } });
  const lower = makeFinding({ original_severity: 'critical', reachability: { state: 'no_call_found', steps: [], truncated: false } });
  const flow = makeFinding({ reachability: { state: 'flow_reported', steps: [{ path: 'helpers/paint.go', line: 10 }], truncated: true } });
  const rows = [legacy, called, lower, flow];
  assert.deepEqual(filterFindings(rows, {}, defaultFilters()), rows);
  assert.equal(groupFindings(rows, 'issue').length, 1);
  for (const row of rows) {
    const reachFilter = row.reachability?.state ?? 'unknown';
    assert.deepEqual(filterFindings(rows, {}, defaultFilters({ reachFilter })), [row]);
  }
  assert.deepEqual(filterFindings(rows, {}, defaultFilters({ search: 'palette' })), [called]);
  assert.deepEqual(filterFindings(rows, {}, defaultFilters({ search: 'paint.go' })), [flow]);
  assert.deepEqual(filterFindings(rows, {}, defaultFilters({ search: 'palette', reachFilter: 'unknown' })), []);
});

test('review gaps includes missing, dependency-only and partial evidence at every relevance level', () => {
  const legacy = makeFinding({ relevance: 'low_confidence', check: 'sast' });
  const dependency = makeFinding({ reachability: { state: 'dependency_only', steps: [], truncated: false } });
  const partial = makeFinding({ reachability: { state: 'flow_reported', steps: [{ root_index: 0, path: 'a.go', line: 3 }], truncated: true } });
  const hidden = makeFinding({ fingerprint: 'suppressed' });
  const findings = [legacy, dependency, partial, hidden, makeFinding({ check: 'secret' }),
    makeFinding({ reachability: { state: 'no_call_found', steps: [], truncated: false } })];
  const suppressions = { suppressed: 'reason' };
  const detail = { findings, annotations: { suppressions }, scan: { engines: [] } } as unknown as SecurityScanDetail;
  const filters = defaultFilters({ reachFilter: 'needs_review', relevanceFilter: 'all' });
  assert.deepEqual(filterFindings(findings, suppressions, filters), [legacy, dependency, partial]);
  const summary = summarizeFindings(detail, false, 'actionable');
  assert.equal(summary.reachTotal, 4);
  assert.equal(summary.reachReviewCount, 3);
  assert.equal(summary.crossRootCount, 1);
  assert.deepEqual(filterFindings(findings, suppressions, { ...filters, reachFilter: 'cross_repo' }), [partial]);
  assert.equal(summarizeFindings(detail, true, 'all').reachReviewCount, 4);
});

test('saved formatting notes keep symbol, location and availability with partial step data', () => {
  const finding: SecurityFinding = {
    fingerprint: 'formatting', engine: 'sarif', check: 'sast', severity: 'low',
    root: '/example/alpha', path: 'notes.md', line: 1, rule: 'wrap', title: 'Wrapping', description: '', fix: '',
  };
  const roots = [finding.root, '/example/beta', null];
  const label = (step: Parameters<typeof traceLocation>[1]) => traceLocation(finding, step, roots).label;
  const step = { symbol: 'wrap [if enabled]', path: 'notes.md', line: 12 };
  assert.equal(label(step), 'wrap [if enabled] · notes.md:12');
  assert.equal(label({ ...step, root_index: 1 }), 'wrap [if enabled] · beta/notes.md:12');
  assert.equal(label({ ...step, root_index: 2 }), 'wrap [if enabled] · Repository unavailable · notes.md:12');
  assert.equal(label({ symbol: 'wrap' }), 'wrap');
  assert.equal(label({ path: 'notes.md' }), 'notes.md');
  assert.equal(label({ line: 3 }), 'Line 3');
  assert.equal(label({}), 'Location not supplied');
});

test('trace links and copied labels respect the saved root order and never fall back after removal', () => {
  const finding = makeFinding();
  const step = { root_index: 0, path: 'same.go', line: 3 };
  assert.deepEqual(traceLocation(finding, step, ['/work/shared', finding.root]), {
    root: '/work/shared', label: 'shared/same.go:3',
  });
  for (const roots of [[], [null, finding.root]]) {
    assert.deepEqual(traceLocation(finding, step, roots), {
      root: null, label: 'Repository unavailable · same.go:3',
    });
  }
  assert.equal(traceLocation(finding, { path: 'same.go', line: 3 }, []).root, finding.root);
});

test('Fix available distinguishes adapter boilerplate from specific guidance and upgrades', () => {
  const fallback = 'Review the Go AST security finding and replace the unsafe construct with a hardened alternative.';
  const review = makeFinding({
    fingerprint: 'review', engine: 'gosec', check: 'sast', fixed_version: null,
    fix: '  ' + fallback + '  ', relevance: 'low_confidence',
  });
  const specific = { ...review, fingerprint: 'specific', fix: 'Apply the supplied change for this location.' };
  const upgrade = makeFinding({ fingerprint: 'upgrade', fix: '', fixed_version: 'v1.2.3' });
  const imported = { ...review, fingerprint: 'imported', engine: 'sample', fix: ' Review the rule guidance. ' };
  const rows = [review, imported, specific, upgrade];
  const options = defaultFilters({ relevanceFilter: 'all', fixAvailableOnly: true });
  assert.deepEqual(filterFindings(rows, {}, options), [specific, upgrade]);
  assert.deepEqual(filterFindings(rows, {}, { ...options, fixAvailableOnly: false }), rows);
});

test('imported producer and precise location are searchable without changing the engine filter', () => {
  const rows = [16, 47].map(start_column => makeFinding({
    path: 'labels.ts', line: 6, engine: 'sarif',
    sarif_source: { name: 'typescript-eslint', version: '8.75.0', start_column },
  }));
  const search = (query: string) => filterFindings(rows, {}, defaultFilters({ engineFilter: 'sarif', search: query }));
  assert.deepEqual(search('typescript-eslint 8.75.0'), rows);
  assert.deepEqual(search('labels.ts:6:47'), [rows[1]]);
  assert.deepEqual(search('labels.ts:6:22'), []);
  assert.deepEqual(filterFindings(rows, {}, defaultFilters({ engineFilter: 'typescript-eslint' })), []);
});
