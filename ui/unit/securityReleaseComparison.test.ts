import { test } from 'node:test';
import assert from 'node:assert/strict';
import { compareSarifReleaseProvenance } from '../src/modules/ide/security/releaseComparison.ts';
import { runReportComparisonPipeline } from '../src/modules/ide/security/compareReportsPipeline.ts';

function sarifDoc(opts: {
  revision: string;
  extensions: Array<{
    name: string;
    version: string;
    rulePackRevision?: string;
    dbUpdatedAt?: string;
    dbDigest?: string;
    activeRules?: string[];
  }>;
  results: Array<{
    fingerprint: string;
    ruleId: string;
    engine: string;
    check: string;
    uri: string;
    line: number;
  }>;
}) {
  return {
    version: '2.1.0',
    runs: [
      {
        versionControlProvenance: [
          {
            repositoryUri: 'https://github.com/acme/app',
            revisionId: opts.revision,
          },
        ],
        tool: {
          driver: { name: 'Otto', version: '0.1.0', rules: [] },
          extensions: opts.extensions.map(ext => ({
            name: ext.name,
            version: ext.version,
            properties: {
              ...(ext.rulePackRevision ? { ottoRulePackRevision: ext.rulePackRevision } : {}),
              ...(ext.dbUpdatedAt ? { ottoDbUpdatedAt: ext.dbUpdatedAt } : {}),
              ...(ext.dbDigest ? { ottoDbDigest: ext.dbDigest } : {}),
              ...(ext.activeRules ? { ottoActiveRules: ext.activeRules } : {}),
            },
          })),
        },
        invocations: [{ executionSuccessful: true }],
        results: opts.results.map(r => ({
          ruleId: r.ruleId,
          level: 'error',
          message: { text: r.ruleId },
          partialFingerprints: { 'otto/v1': r.fingerprint },
          properties: { engine: r.engine, check: r.check },
          locations: [
            {
              physicalLocation: {
                artifactLocation: { uri: r.uri, uriBaseId: 'ROOT_0' },
                region: { startLine: r.line },
              },
            },
          ],
        })),
      },
    ],
  };
}

test('OT-18.01: rescanning identical code after dropping a rule reports lost coverage and refuses fixed', () => {
  const rev = 'a'.repeat(40);
  const baseline = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'opengrep',
        version: '1.9.0',
        rulePackRevision: 'pack-v1',
        activeRules: ['rule-sqli', 'rule-xss'],
      },
    ],
    results: [
      {
        fingerprint: 'fp-sqli',
        ruleId: 'rule-sqli',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/db.ts',
        line: 12,
      },
      {
        fingerprint: 'fp-xss',
        ruleId: 'rule-xss',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/ui.ts',
        line: 34,
      },
    ],
  });
  const target = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'opengrep',
        version: '1.9.0',
        rulePackRevision: 'pack-v2',
        activeRules: ['rule-xss'],
      },
    ],
    results: [
      {
        fingerprint: 'fp-xss',
        ruleId: 'rule-xss',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/ui.ts',
        line: 34,
      },
    ],
  });

  const cmp = compareSarifReleaseProvenance(baseline, target);
  assert.equal(cmp.identicalCode, true);
  assert.equal(cmp.summary.persisted, 1);
  assert.equal(cmp.summary.fixed, 0);
  assert.equal(cmp.summary.lostCoverage, 1);
  assert.equal(cmp.lostCoverageFindings.length, 1);
  assert.equal(cmp.lostCoverageFindings[0].rule, 'rule-sqli');
  assert.equal(cmp.lostCoverageFindings[0].disposition, 'lost_coverage');
  assert.equal(cmp.lostCoverageFindings[0].attribution, 'scanner_or_rule_change');
  assert.deepEqual(cmp.coverageChanges[0].droppedRules, ['rule-sqli']);
});

test('OT-18.01: Trivy DB update and rule-pack additions on identical code are not misattributed to code_change', () => {
  const rev = 'b'.repeat(40);
  const baseline = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'trivy',
        version: '0.77.0',
        dbUpdatedAt: '2026-12-01T00:00:00Z',
        dbDigest: 'sha256:1111',
      },
      {
        name: 'opengrep',
        version: '1.9.0',
        rulePackRevision: 'pack-v1',
        activeRules: ['rule-a'],
      },
    ],
    results: [],
  });
  const target = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'trivy',
        version: '0.77.0',
        dbUpdatedAt: '2026-12-20T00:00:00Z',
        dbDigest: 'sha256:2222',
      },
      {
        name: 'opengrep',
        version: '1.10.0',
        rulePackRevision: 'pack-v2',
        activeRules: ['rule-a', 'rule-b'],
      },
    ],
    results: [
      {
        fingerprint: 'fp-cve',
        ruleId: 'CVE-2026-99999',
        engine: 'trivy',
        check: 'vulnerability',
        uri: 'package-lock.json',
        line: 20,
      },
      {
        fingerprint: 'fp-rule-b',
        ruleId: 'rule-b',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/app.ts',
        line: 8,
      },
    ],
  });

  const cmp = compareSarifReleaseProvenance(baseline, target);
  assert.equal(cmp.summary.introducedCodeChange, 0);
  assert.equal(cmp.summary.introducedDbUpdate, 1);
  assert.equal(cmp.summary.introducedScannerOrRuleChange, 1);
});

test('OT-18.01: genuine code change under identical scanner and rules attributes to code_change', () => {
  const ext = [
    {
      name: 'opengrep',
      version: '1.9.0',
      rulePackRevision: 'pack-v1',
      activeRules: ['rule-sqli', 'rule-xss'],
    },
  ];
  const baseline = sarifDoc({
    revision: '1'.repeat(40),
    extensions: ext,
    results: [
      {
        fingerprint: 'fp-sqli',
        ruleId: 'rule-sqli',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/db.ts',
        line: 12,
      },
    ],
  });
  const target = sarifDoc({
    revision: '2'.repeat(40),
    extensions: ext,
    results: [
      {
        fingerprint: 'fp-xss',
        ruleId: 'rule-xss',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/ui.ts',
        line: 34,
      },
    ],
  });

  const cmp = compareSarifReleaseProvenance(baseline, target);
  assert.equal(cmp.identicalCode, false);
  assert.equal(cmp.summary.fixed, 1);
  assert.equal(cmp.summary.lostCoverage, 0);
  assert.equal(cmp.summary.introducedCodeChange, 1);
});

test('OT-18.01: dropping the last active rule to an explicit empty rule list reports lost coverage through the worker pipeline', async () => {
  const rev = 'f'.repeat(40);
  const baseline = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'opengrep',
        version: '1.9.0',
        rulePackRevision: 'pack-v1',
        activeRules: ['rule-sqli'],
      },
    ],
    results: [
      {
        fingerprint: 'fp-sqli',
        ruleId: 'rule-sqli',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/db.ts',
        line: 12,
      },
    ],
  });
  const target = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'opengrep',
        version: '1.9.0',
        rulePackRevision: 'pack-v1',
        activeRules: [],
      },
    ],
    results: [],
  });

  // Direct comparison
  const direct = compareSarifReleaseProvenance(baseline, target);
  assert.equal(direct.identicalCode, true);
  assert.equal(direct.summary.fixed, 0, 'last dropped rule must not count as fixed');
  assert.equal(direct.summary.lostCoverage, 1);
  assert.deepEqual(direct.coverageChanges[0].droppedRules, ['rule-sqli']);

  // Worker pipeline used by Compare with SARIF (both one-to-empty and two-to-one)
  const pipedEmpty = await runReportComparisonPipeline(baseline, target);
  assert.ok(pipedEmpty.releaseComparison);
  assert.equal(pipedEmpty.releaseComparison.summary.fixed, 0);
  assert.equal(pipedEmpty.releaseComparison.summary.lostCoverage, 1);
  assert.deepEqual(pipedEmpty.releaseComparison.coverageChanges[0].droppedRules, ['rule-sqli']);

  const twoBaseline = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'opengrep',
        version: '1.9.0',
        rulePackRevision: 'pack-v1',
        activeRules: ['rule-sqli', 'rule-xss'],
      },
    ],
    results: [
      {
        fingerprint: 'fp-sqli',
        ruleId: 'rule-sqli',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/db.ts',
        line: 12,
      },
      {
        fingerprint: 'fp-xss',
        ruleId: 'rule-xss',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/ui.ts',
        line: 34,
      },
    ],
  });
  const oneTarget = sarifDoc({
    revision: rev,
    extensions: [
      {
        name: 'opengrep',
        version: '1.9.0',
        rulePackRevision: 'pack-v2',
        activeRules: ['rule-xss'],
      },
    ],
    results: [
      {
        fingerprint: 'fp-xss',
        ruleId: 'rule-xss',
        engine: 'opengrep',
        check: 'sast',
        uri: 'src/ui.ts',
        line: 34,
      },
    ],
  });
  const pipedTwoToOne = await runReportComparisonPipeline(twoBaseline, oneTarget);
  assert.ok(pipedTwoToOne.releaseComparison);
  assert.equal(pipedTwoToOne.releaseComparison.summary.persisted, 1);
  assert.equal(pipedTwoToOne.releaseComparison.summary.fixed, 0);
  assert.equal(pipedTwoToOne.releaseComparison.summary.lostCoverage, 1);
});

test('OT-18.04: compare worker pipeline explains differing severities on matched SARIF findings', async () => {
  const rev = '9'.repeat(40);
  const left = sarifDoc({
    revision: rev,
    extensions: [{ name: 'trivy', version: '0.77.0', activeRules: ['CVE-2026-1001'] }],
    results: [
      {
        fingerprint: 'fp-open',
        ruleId: 'CVE-2026-1001',
        engine: 'trivy',
        check: 'vulnerability',
        uri: 'packages/api/package-lock.json',
        line: 120,
      },
    ],
  });
  (left.runs[0].results[0].properties as Record<string, unknown>).severity = 'high';
  (left.runs[0].results[0].properties as Record<string, unknown>).cvssVersion = '3.1';

  const right = sarifDoc({
    revision: rev,
    extensions: [{ name: 'nvd-feed', version: '1.0.0', activeRules: ['CVE-2026-1001'] }],
    results: [
      {
        fingerprint: 'fp-open',
        ruleId: 'CVE-2026-1001',
        engine: 'nvd-feed',
        check: 'vulnerability',
        uri: 'packages/api/package-lock.json',
        line: 120,
      },
    ],
  });
  (right.runs[0].results[0].properties as Record<string, unknown>).severity = 'critical';
  (right.runs[0].results[0].properties as Record<string, unknown>).cvssVersion = '4.0';

  const piped = await runReportComparisonPipeline(left, right);
  assert.equal(piped.severityDivergences.length, 1);
  assert.equal(piped.severityDivergences[0].trace.finding_fingerprint, 'fp-open');
  assert.equal(piped.severityDivergences[0].differs, true);
  assert.ok(piped.severityDivergences[0].causes.includes('cvss_version_difference'));
});
