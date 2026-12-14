import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityFinding, SecurityScanDetail } from '../src/lib/api/types';
import {
  analyzeReviewContinuity,
  isImportedReport,
  OCCURRENCE_KEY_COVERAGE,
} from '../src/modules/ide/security/reviewContinuity.ts';
import { reviewState } from '../src/modules/ide/security/securityReportActions.ts';

function finding(overrides: Partial<SecurityFinding> = {}): SecurityFinding {
  return {
    fingerprint: 'fp-default',
    engine: 'opengrep',
    check: 'sast',
    severity: 'high',
    relevance: 'applicable',
    root: '/work/alpha-service',
    path: 'src/auth.go',
    line: 10,
    end_line: 10,
    rule: 'GO-SQLI-1',
    title: 'SQL query construction',
    description: 'Synthetic finding for continuity tests.',
    fix: '',
    ...overrides,
  };
}

function scanDetail(
  id: string,
  findings: SecurityFinding[],
  opts: {
    engines?: SecurityScanDetail['scan']['engines'];
    scanned_roots?: string[];
    suppressions?: Record<string, string>;
    false_positives?: string[];
    in_progress?: Record<string, { repo_id: string; number: number }>;
    outcomes?: SecurityScanDetail['annotations']['outcomes'];
  } = {},
): SecurityScanDetail {
  return {
    scan: {
      id,
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-14T08:00:00Z',
      started_at: '2026-12-14T08:00:00Z',
      finished_at: '2026-12-14T08:00:05Z',
      count: findings.length,
      truncated: false,
      engine: null,
      metrics: null,
      error: null,
      skipped: [],
      scanned_roots: opts.scanned_roots ?? ['/work/alpha-service', '/work/beta-service'],
      engines: opts.engines ?? [{ name: 'opengrep', mode: 'full', metrics: { wall_ms: 120, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 }, version: {
        version: 'fixture-1', updated_at: '2026-12-13T08:00:00Z', checked_at: '2026-12-14T08:00:00Z',
      } }],
    },
    findings,
    truncated: false,
    annotations: {
      suppressions: opts.suppressions ?? {},
      false_positives: opts.false_positives ?? [],
      in_progress: opts.in_progress ?? {},
      outcomes: opts.outcomes ?? {},
      existing: [],
      baseline: [],
    },
  };
}

test('R3: a new review with the same label keeps each report’s reason and never assigns it to a sibling', () => {
  const copy = (fingerprint: string, line: number) => finding({ fingerprint, path: 'copy.txt', line, end_line: line });
  const prior = scanDetail('first', [
    finding({ fingerprint: 'original' }), copy('left', 5), copy('right', 15),
  ], {
    suppressions: { original: 'First reason', left: 'First copy' },
    outcomes: { original: 'duplicate', left: 'duplicate' },
  });
  const next = scanDetail('second', [
    finding({ fingerprint: 'updated', severity: 'medium' }), copy('one', 6), copy('two', 16),
  ], {
    suppressions: { updated: 'Revised reason', one: 'Only this copy' },
    outcomes: { updated: 'duplicate', one: 'duplicate' },
  });
  const result = analyzeReviewContinuity(next, prior);
  assert.equal(result.carried.length, 0);
  assert.equal(result.reopened.length, 0);
  assert.equal(result.reviewed.length, 2);
  const [unique, repeated] = result.reviewed;
  assert.equal(unique.priorDecision?.reason, 'First reason');
  assert.equal(unique.currentDecision?.reason, 'Revised reason');
  assert.deepEqual(unique.reasons, ['Severity changed (high → medium)']);
  assert.equal(repeated.prior, undefined);
  assert.equal(repeated.priorDecision, undefined);
  assert.equal(repeated.currentDecision?.reason, 'Only this copy');
  assert.deepEqual(result.ambiguous.map(x => x.current.fingerprint), ['two']);
  assert.equal(result.ambiguous[0].proposalDecision, undefined);
});

test('R3: a new reason or PR is a current decision even when the occurrence is unchanged', () => {
  const rows = [finding({ fingerprint: 'one' }), finding({ fingerprint: 'two', path: 'other.txt' })];
  const detail = (id: string, reason: string, repo_id: string) => scanDetail(id, rows, {
    suppressions: { one: reason }, outcomes: { one: 'duplicate' }, in_progress: { two: { repo_id, number: 8 } },
  });
  const latest = detail('B', 'Second', 'repo-b');
  const result = analyzeReviewContinuity(latest, detail('A', 'First', 'repo-a'));
  assert.equal(result.carried.length, 0);
  assert.deepEqual(result.reviewed.map(x => x.priorDecision?.reason ?? x.priorDecision?.repoId), ['First', 'repo-a']);
  assert.deepEqual(result.reviewed.map(x => x.currentDecision?.reason ?? x.currentDecision?.repoId), ['Second', 'repo-b']);
  const stable = analyzeReviewContinuity(detail('C', 'Second', 'repo-b'), latest);
  assert.equal(stable.carried.length, 2);
  assert.equal(stable.reviewed.length, 0);
  assert.equal(stable.reopened.length, 0);
});

test('R2: carried suppression and PR link survive line shift and root reorder with zero editor diagnostics', () => {
  const prior = scanDetail(
    'scan-r2-prior',
    [
      finding({ fingerprint: 'fp-sast-1', line: 4, end_line: 4 }),
      finding({
        fingerprint: 'fp-sca-1',
        engine: 'trivy',
        check: 'vulnerability',
        path: 'go.mod',
        line: 5,
        rule: 'CVE-2099-1001',
        title: 'lib-core advisory',
        package_name: 'lib-core',
        installed_version: '1.2.0',
        fixed_version: '1.2.5',
      }),
    ],
    {
      scanned_roots: ['/work/alpha-service', '/work/beta-service'],
      suppressions: { 'fp-sast-1': 'Handled by gateway middleware' },
      in_progress: { 'fp-sca-1': { repo_id: 'alpha-service', number: 84 } },
    },
  );

  // Line inserted above (line 4 -> 14), roots reordered (beta first, alpha second), decisions carried
  const current = scanDetail(
    'scan-r2-next',
    [
      finding({ fingerprint: 'fp-sast-shifted', line: 14, end_line: 14 }),
      finding({
        fingerprint: 'fp-sca-reordered',
        engine: 'trivy',
        check: 'vulnerability',
        path: 'go.mod',
        line: 5,
        rule: 'CVE-2099-1001',
        title: 'lib-core advisory',
        package_name: 'lib-core',
        installed_version: '1.2.0',
        fixed_version: '1.2.5',
      }),
    ],
    {
      scanned_roots: ['/work/beta-service', '/work/alpha-service'],
      suppressions: { 'fp-sast-shifted': 'Handled by gateway middleware' },
      in_progress: { 'fp-sca-reordered': { repo_id: 'alpha-service', number: 84 } },
    },
  );

  const result = analyzeReviewContinuity(current, prior);
  assert.equal(result.carried.length, 2);
  assert.equal(result.reopened.length, 0);
  assert.equal(result.ambiguous.length, 0);
  assert.match(result.carried[0].reasons[0], /line shift \(src\/auth\.go:4 → src\/auth\.go:14\)/);
  assert.equal(result.carried[1].priorDecision?.label, 'In progress · PR #84');
  // Carried decisions leave zero open items (both suppressed and PR-linked excluded from open queue)
  const state = reviewState(current);
  assert.equal(state.counts.pending, 1);
  assert.equal(state.counts.dismissed, 1);
  assert.equal(current.findings.length - state.counts.pending - state.counts.dismissed, 0);
});

test('R3: changed evidence, installed version, dependency scope, and altered span reopen once with exact reasons', () => {
  const prior = scanDetail(
    'scan-r3-prior',
    [
      finding({
        fingerprint: 'ev-old',
        path: 'src/ev.go',
        line: 12,
        rule: 'R3-EV',
        title: 'Evidence change item',
        reachability: { state: 'no_call_found', steps: [], truncated: false },
      }),
      finding({
        fingerprint: 'ver-old',
        engine: 'trivy',
        check: 'vulnerability',
        path: 'go.mod',
        line: 8,
        rule: 'CVE-2099-2001',
        title: 'Version bump item',
        package_name: 'pkg-ver',
        installed_version: '1.0.0',
        fixed_version: '1.5.0',
      }),
      finding({
        fingerprint: 'scope-old',
        engine: 'trivy',
        check: 'vulnerability',
        root: '/work/alpha-service',
        path: 'go.mod',
        line: 9,
        rule: 'CVE-2099-2002',
        title: 'Scope shift item',
        package_name: 'pkg-scope',
        installed_version: '2.0.0',
      }),
      finding({
        fingerprint: 'span-old',
        path: 'src/span.go',
        line: 20,
        end_line: 22,
        rule: 'R3-SPAN',
        title: 'Altered span item',
      }),
    ],
    {
      suppressions: {
        'ev-old': 'Unreachable in earlier build',
        'ver-old': 'Accepted on 1.0.0',
        'scope-old': 'Only in internal tool',
        'span-old': 'Reviewed old implementation',
      },
      false_positives: ['span-old'],
    },
  );

  const current = scanDetail('scan-r3-current', [
    finding({
      fingerprint: 'ev-new',
      path: 'src/ev.go',
      line: 12,
      rule: 'R3-EV',
      title: 'Evidence change item',
      reachability: { state: 'called', steps: [], truncated: false },
    }),
    finding({
      fingerprint: 'ver-new',
      engine: 'trivy',
      check: 'vulnerability',
      path: 'go.mod',
      line: 8,
      rule: 'CVE-2099-2001',
      title: 'Version bump item',
      package_name: 'pkg-ver',
      installed_version: '1.1.0',
      fixed_version: '1.5.0',
    }),
    finding({
      fingerprint: 'scope-new',
      engine: 'trivy',
      check: 'vulnerability',
      root: '/work/beta-service',
      path: 'services/api/go.mod',
      line: 9,
      rule: 'CVE-2099-2002',
      title: 'Scope shift item',
      package_name: 'pkg-scope',
      installed_version: '2.0.0',
    }),
    finding({
      fingerprint: 'span-new',
      path: 'src/span.go',
      line: 20,
      end_line: 25,
      rule: 'R3-SPAN',
      title: 'Altered span item',
    }),
  ]);

  const result = analyzeReviewContinuity(current, prior);
  assert.equal(result.reopened.length, 4);
  assert.equal(result.ambiguous.length, 0);

  const byFp = new Map(result.reopened.map((e) => [e.current.fingerprint, e]));
  assert.deepEqual(byFp.get('ev-new')?.changedFields, ['evidence']);
  assert.match(byFp.get('ev-new')!.reasons[0], /No call in build → Symbol called/);
  assert.equal(byFp.get('ev-new')?.priorDecision?.reason, 'Unreachable in earlier build');

  assert.deepEqual(byFp.get('ver-new')?.changedFields, ['installed_version']);
  assert.match(byFp.get('ver-new')!.reasons[0], /1\.0\.0 → 1\.1\.0/);

  assert.deepEqual(byFp.get('scope-new')?.changedFields, ['dependency_scope']);
  assert.match(byFp.get('scope-new')!.reasons[0], /alpha-service\/go\.mod → beta-service\/services\/api\/go\.mod/);

  assert.deepEqual(byFp.get('span-new')?.changedFields, ['reported_span']);
  assert.equal(byFp.get('span-new')?.priorDecision?.label, 'False positive');
});

test('R3: identical repeated blocks stay ambiguous and never inherit one another’s decision', () => {
  const prior = scanDetail(
    'scan-rep-prior',
    [
      finding({ fingerprint: 'rep-a', path: 'src/dup.go', line: 5, end_line: 5, rule: 'R3-DUP' }),
      finding({ fingerprint: 'rep-b', path: 'src/dup.go', line: 15, end_line: 15, rule: 'R3-DUP' }),
    ],
    { suppressions: { 'rep-a': 'Reviewed first copy' } },
  );
  const current = scanDetail('scan-rep-cur', [
    finding({ fingerprint: 'rep-a2', path: 'src/dup.go', line: 6, end_line: 6, rule: 'R3-DUP' }),
    finding({ fingerprint: 'rep-b2', path: 'src/dup.go', line: 16, end_line: 16, rule: 'R3-DUP' }),
  ]);

  const result = analyzeReviewContinuity(current, prior);
  assert.equal(result.reopened.length, 0);
  assert.equal(result.proposals.length, 0);
  assert.equal(result.ambiguous.length, 2);
  for (const item of result.ambiguous) {
    assert.equal(item.proposalDecision, undefined);
    assert.match(item.reasons[0], /ambiguous match; prior decision not reused/i);
  }
});

test('R5: reimported SARIF proposes reviewer-confirmed carryover only for exact same-root provenance and blocks cross-root identical filenames', () => {
  const prior = scanDetail(
    'scan-r5-prior',
    [
      finding({
        fingerprint: 'imp-prev-same',
        engine: 'sarif',
        root: '/work/alpha-service',
        path: 'src/auth.go',
        line: 12,
        end_line: 12,
        rule: 'EXT-101',
        title: 'External tool match',
        sarif_source: { name: 'ExternalTool', version: '2.0' },
      }),
      finding({
        fingerprint: 'imp-prev-noline',
        engine: 'sarif',
        root: '/work/alpha-service',
        path: 'src/legacy.go',
        line: null,
        end_line: null,
        rule: 'EXT-102',
        title: 'No-line match',
        sarif_source: { name: 'ExternalTool', version: '2.0' },
      }),
    ],
    {
      engines: [],
      suppressions: {
        'imp-prev-same': 'Reviewed in alpha-service',
        'imp-prev-noline': 'Legacy dismissal without line',
      },
    },
  );

  const reimport = scanDetail(
    'scan-r5-reimport',
    [
      // Exact same root + path + line + rule + producer -> reviewable proposal
      finding({
        fingerprint: 'imp-cur-same',
        engine: 'sarif',
        root: '/work/alpha-service',
        path: 'src/auth.go',
        line: 12,
        end_line: 12,
        rule: 'EXT-101',
        title: 'External tool match',
        sarif_source: { name: 'ExternalTool', version: '2.0' },
      }),
      // Identical relative filename src/auth.go in beta-service -> MUST NOT share alpha-service suppression!
      finding({
        fingerprint: 'imp-cur-other-root',
        engine: 'sarif',
        root: '/work/beta-service',
        path: 'src/auth.go',
        line: 12,
        end_line: 12,
        rule: 'EXT-101',
        title: 'External tool match',
        sarif_source: { name: 'ExternalTool', version: '2.0' },
      }),
      // Missing line provenance -> unmatched import requiring fresh review
      finding({
        fingerprint: 'imp-cur-noline',
        engine: 'sarif',
        root: '/work/alpha-service',
        path: 'src/legacy.go',
        line: null,
        end_line: null,
        rule: 'EXT-102',
        title: 'No-line match',
        sarif_source: { name: 'ExternalTool', version: '2.0' },
      }),
    ],
    { engines: [] },
  );

  assert.equal(isImportedReport(reimport), true);
  assert.ok(OCCURRENCE_KEY_COVERAGE.some((row) => row.keyScope === 'report' && /SARIF/.test(row.recordType)));

  const result = analyzeReviewContinuity(reimport, prior);
  assert.equal(result.proposals.length, 1);
  assert.equal(result.proposals[0].current.fingerprint, 'imp-cur-same');
  assert.deepEqual(result.proposals[0].proposalDecision, {
    state: 'not_relevant',
    reason: 'Reviewed in alpha-service',
    false_positive: false,
  });

  assert.equal(result.unmatchedImports.length, 2);
  const byFp = new Map(result.unmatchedImports.map((e) => [e.current.fingerprint, e]));
  assert.match(byFp.get('imp-cur-other-root')!.reasons[0], /identical file names in two roots never share a suppression/i);
  assert.equal(byFp.get('imp-cur-other-root')?.proposalDecision, undefined);
  assert.match(byFp.get('imp-cur-noline')!.reasons[0], /lacks sufficient location or producer provenance/i);
  assert.equal(byFp.get('imp-cur-noline')?.proposalDecision, undefined);
});

test('R4: file rename and formatting-only edit require reviewer confirmation while surrounding interpretation changes and ambiguous renames stay open', () => {
  const prior = scanDetail(
    'scan-r4-prior',
    [
      finding({
        fingerprint: 'r4-rename-old',
        path: 'src/old_auth.go',
        line: 10,
        end_line: 10,
        rule: 'R4-RENAME',
        title: 'Renamed auth check',
      }),
      finding({
        fingerprint: 'r4-fmt-old',
        path: 'src/fmt.go',
        line: 8,
        end_line: 8,
        rule: 'R4-FMT',
        title: 'Formatted query builder',
      }),
      finding({
        fingerprint: 'r4-ctx-old',
        path: 'src/context.go',
        line: 14,
        end_line: 14,
        rule: 'R4-CTX',
        title: 'Surrounding guard removed',
        description: 'Input guarded by allowlist helper.',
      }),
      finding({
        fingerprint: 'r4-amb-old',
        path: 'src/original.go',
        line: 6,
        end_line: 6,
        rule: 'R4-AMB',
        title: 'Duplicated renamed file',
      }),
    ],
    {
      suppressions: {
        'r4-rename-old': 'Reviewed by security architect',
        'r4-fmt-old': 'Formatting-only wrapper',
        'r4-ctx-old': 'Allowlist checked above call',
        'r4-amb-old': 'Reviewed single original',
      },
    },
  );

  const current = scanDetail('scan-r4-current', [
    finding({
      fingerprint: 'r4-rename-new',
      path: 'src/renamed_auth.go',
      line: 10,
      end_line: 10,
      rule: 'R4-RENAME',
      title: 'Renamed auth check',
    }),
    finding({
      fingerprint: 'r4-fmt-new',
      path: 'src/fmt.go',
      line: 8,
      end_line: 8,
      rule: 'R4-FMT',
      title: 'Formatted query builder',
    }),
    finding({
      fingerprint: 'r4-ctx-new',
      path: 'src/context.go',
      line: 14,
      end_line: 14,
      rule: 'R4-CTX',
      title: 'Surrounding guard removed',
      description: 'Direct user input reaches sink without allowlist helper.',
    }),
    finding({
      fingerprint: 'r4-amb-new-1',
      path: 'src/copy_a.go',
      line: 6,
      end_line: 6,
      rule: 'R4-AMB',
      title: 'Duplicated renamed file',
    }),
    finding({
      fingerprint: 'r4-amb-new-2',
      path: 'src/copy_b.go',
      line: 6,
      end_line: 6,
      rule: 'R4-AMB',
      title: 'Duplicated renamed file',
    }),
  ]);

  const result = analyzeReviewContinuity(current, prior);
  assert.equal(result.uncertainCarryovers.length, 2);
  const byCarry = new Map(result.uncertainCarryovers.map((e) => [e.current.fingerprint, e]));
  assert.equal(byCarry.get('r4-rename-new')?.carryoverKind, 'file_rename');
  assert.equal(byCarry.get('r4-rename-new')?.prior?.path, 'src/old_auth.go');
  assert.deepEqual(byCarry.get('r4-rename-new')?.proposalDecision, {
    state: 'not_relevant',
    reason: 'Reviewed by security architect',
    false_positive: false,
  });
  assert.equal(byCarry.get('r4-fmt-new')?.carryoverKind, 'formatting_edit');
  assert.ok(byCarry.get('r4-fmt-new')?.proposalDecision);

  assert.equal(result.reopened.length, 1);
  assert.equal(result.reopened[0].current.fingerprint, 'r4-ctx-new');
  assert.equal(result.reopened[0].proposalDecision, undefined);
  assert.match(result.reopened[0].reasons[0], /Surrounding context affecting interpretation changed/i);

  assert.equal(result.ambiguous.length, 2);
  for (const item of result.ambiguous) {
    assert.equal(item.proposalDecision, undefined);
    assert.match(item.reasons[0], /Multiple candidate files match this move/i);
  }
});
