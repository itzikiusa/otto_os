import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  applyRepoMoveMapping,
  assessFindingReachabilityCertainty,
  assessReachabilityCertainty,
  assessUncommittedReport,
  attachInternalRemediationGuidance,
  buildReportQualitySnapshot,
  comparePolicyThresholds,
  computeSavedReviewCounts,
  createMemoryStorage,
  createOwnerRoutedExpirySink,
  deriveOrphanedSuppressionsForScan,
  detectMultiVersionWaivers,
  detectOrphanedSuppressions,
  dispatchDueExpiryNotifications,
  enqueueOwnerNotification,
  estimateDownstreamTestScope,
  evaluateCiReviewStatusPolicy,
  explainSeverityDivergences,
  exposeIncompleteManifests,
  extractDatabaseSnapshots,
  groupCompatibleUpgradeSets,
  identifyCiReviewExceptionImpact,
  identifyDecisiveExceptions,
  loadConfiguredWaivers,
  loadInternalGuidance,
  loadLifecycleEvents,
  loadOwnerNotifications,
  loadRepoMoveMappings,
  loadReviewerConfidence,
  loadTrackedExpiryScans,
  loadWorkspaceDefinitions,
  mapPackagesToWorkspaces,
  parsePolicyLimitInput,
  planExpiryNotifications,
  previewSanitizedExport,
  previewSharedConstraintChange,
  recordLifecycleEvent,
  recordReviewerConfidence,
  relocateEvidenceLinks,
  resolveAuthorizedTraceRoots,
  routeUnresolvedOwnership,
  saveConfiguredWaivers,
  saveInternalGuidance,
  saveRepoMoveMappings,
  saveReviewerConfidence,
  saveTrackedExpiryScan,
  saveWorkspaceDefinitions,
  separateDirectAndTransitive,
  serializeSanitizedExport,
  startExpiryReminderMonitor,
  traceInheritedLicenseDecisions,
  trackResolutionTimelines,
  type ExpiryNotification,
  type ReportScanInput,
  type WorkspaceDefinition,
} from '../src/modules/ide/security/reportQuality.ts';
import { traceLocation } from '../src/modules/ide/security/securityViewModel.ts';

function syntheticReport(): ReportScanInput {
  return {
    scan: {
      id: 'scan-p5-synthetic-001',
      status: 'completed',
      created_at: '2026-12-20T18:00:00Z',
      started_at: '2026-12-20T17:58:00Z',
      finished_at: '2026-12-20T18:00:00Z',
      engine: null,
      metrics: { wall_ms: 1200, peak_cpu_percent: 12, peak_rss_bytes: 64_000_000 },
      error: null,
      count: 4,
      engines: [
        {
          name: 'trivy',
          version: {
            version: '0.77.0',
            updated_at: '2026-12-10T00:00:00Z',
            checked_at: '2026-12-20T17:58:00Z',
          },
          metrics: { wall_ms: 900, peak_cpu_percent: 10, peak_rss_bytes: 50_000_000 },
          mode: 'full',
          provenance: {
            rule_pack_revision: 'trivy-rules-2026.12',
            db_updated_at: '2026-12-10T00:00:00Z',
            db_digest: 'sha256:abc123def456',
            active_rules: ['CVE-2026-1001'],
          },
        },
      ],
      trigger: 'manual',
      skipped: [
        { engine: 'govulncheck', reason: 'go binary not installed', failed: false },
      ],
      scanned_roots: ['/Users/dev/acme-monorepo'],
      truncated: false,
      vcs_provenance: [
        {
          repository_uri: 'https://git.internal.local/acme/monorepo.git',
          revision_id: 'a'.repeat(40),
          branch: 'feat/security-pass5',
          dirty: true,
        },
      ],
    },
    findings: [
      {
        fingerprint: 'fp-open',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        root: '/Users/dev/acme-monorepo',
        path: 'packages/api/package-lock.json',
        line: 120,
        end_line: 125,
        rule: 'CVE-2026-1001',
        title: 'Prototype pollution in lodash',
        description:
          'Vulnerable lodash copy with leaked token ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890',
        fix: 'Upgrade lodash to 4.17.21',
        cve_ids: ['CVE-2026-1001'],
        cwe_ids: ['CWE-1321'],
        package_name: 'lodash',
        installed_version: '4.17.19',
        fixed_version: '4.17.21',
        references: ['https://nvd.nist.gov/vuln/detail/CVE-2026-1001'],
        original_severity: 'critical',
        relevance: 'runtime_mitigated',
        mitigation_reason: 'Input sanitizer blocks __proto__ keys',
        reachability: {
          state: 'dependency_only',
          steps: [
            { root_index: 0, symbol: 'api@1.0.0', path: 'packages/api/package.json', line: 10 },
            { root_index: 0, symbol: 'express@4.18.2', path: 'packages/api/package-lock.json', line: 50 },
            { root_index: 0, symbol: 'lodash@4.17.19', path: 'packages/api/package-lock.json', line: 120 },
          ],
          truncated: false,
        },
        suppressions: [],
      },
      {
        fingerprint: 'fp-dup',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        root: '/Users/dev/acme-monorepo',
        path: 'packages/api/package-lock.json',
        line: 210,
        end_line: 215,
        rule: 'CVE-2026-1001',
        title: 'Prototype pollution in lodash (duplicate copy)',
        description: 'Second nested copy of lodash',
        fix: 'Upgrade lodash to 4.17.21',
        cve_ids: ['CVE-2026-1001'],
        cwe_ids: ['CWE-1321'],
        package_name: 'lodash',
        installed_version: '4.17.20',
        fixed_version: '4.17.21',
        references: [],
        original_severity: null,
        relevance: 'applicable',
        mitigation_reason: null,
        reachability: {
          state: 'no_call_found',
          steps: [],
          truncated: false,
        },
        suppressions: [
          {
            kind: 'inSource',
            status: 'accepted',
            justification: 'Covered by lodash waiver',
            expires_at: '2026-12-23T00:00:00Z',
            source_file: '.ottoignore',
            author: 'alice@acme.test',
          },
        ],
      },
      {
        fingerprint: 'fp-resolved',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        root: '/Users/dev/acme-monorepo',
        path: 'packages/web/package-lock.json',
        line: 44,
        end_line: null,
        rule: 'CVE-2026-2002',
        title: 'ReDoS in legacy-parser',
        description: 'Resolved after removing legacy-parser',
        fix: 'Upgrade legacy-parser to 2.1.0',
        cve_ids: ['CVE-2026-2002'],
        cwe_ids: ['CWE-1333'],
        package_name: 'legacy-parser',
        installed_version: '1.4.0',
        fixed_version: '2.1.0',
        references: [],
        original_severity: null,
        relevance: 'applicable',
        mitigation_reason: null,
        reachability: null,
        suppressions: [
          {
            kind: 'inSource',
            status: 'accepted',
            justification: 'Temporary waiver before removal',
            expires_at: '2026-12-22T12:00:00Z',
            source_file: '.ottoignore',
            author: 'bob@acme.test',
          },
        ],
      },
      {
        fingerprint: 'fp-waived',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'critical',
        root: '/Users/dev/acme-monorepo',
        path: 'packages/shared/package-lock.json',
        line: 88,
        end_line: null,
        rule: 'CVE-2026-3003',
        title: 'RCE in direct-http',
        description: 'Critical vulnerability in direct-http',
        fix: 'Upgrade direct-http to 3.0.1',
        cve_ids: ['CVE-2026-3003'],
        cwe_ids: ['CWE-94'],
        package_name: 'direct-http',
        installed_version: '2.9.0',
        fixed_version: '3.0.1',
        references: [],
        original_severity: null,
        relevance: 'applicable',
        mitigation_reason: null,
        reachability: {
          state: 'called',
          steps: [
            { root_index: 0, symbol: 'shared@1.0.0', path: 'packages/shared/src/client.ts', line: 15 },
            { root_index: 0, symbol: 'direct-http@2.9.0', path: 'packages/shared/package-lock.json', line: 88 },
          ],
          truncated: false,
        },
        suppressions: [
          {
            kind: 'inSource',
            status: 'accepted',
            justification: 'Compensating WAF rule active',
            expires_at: '2026-12-21T12:00:00Z',
            source_file: '.snyk',
            author: 'carol@acme.test',
          },
        ],
      },
    ],
    annotations: {
      outcomes: {
        'fp-dup': 'duplicate',
        'fp-resolved': 'confirmed',
        'fp-waived': 'accepted_risk',
      },
      existing: [],
      baseline: [],
      suppressions: {
        'fp-dup': 'Duplicate of fp-open',
        'fp-resolved': 'Resolved in PR #42',
        'fp-waived': 'Temporary risk acceptance pending Q1 upgrade',
      },
      false_positives: [],
      in_progress: {},
    },
    truncated: false,
    finding_count: 4,
  };
}

function syntheticWorkspaces(): WorkspaceDefinition[] {
  return [
    {
      workspace_id: 'ws-shared',
      name: 'shared',
      path_prefix: 'packages/shared',
      owner_team: 'platform-team',
      build_targets: ['shared:build'],
      test_command: 'npm test --workspace packages/shared',
      dependencies: ['lodash', 'direct-http'],
    },
    {
      workspace_id: 'ws-api',
      name: 'api',
      path_prefix: 'packages/api',
      owner_team: 'api-team',
      build_targets: ['api:build', 'api:docker'],
      test_command: 'npm test --workspace packages/api',
      dependencies: ['shared', 'lodash'],
    },
    {
      workspace_id: 'ws-web',
      name: 'web',
      path_prefix: 'packages/web',
      owner_team: 'web-team',
      build_targets: ['web:bundle'],
      test_command: 'npm test --workspace packages/web',
      dependencies: ['api', 'legacy-parser'],
    },
  ];
}

test('OT-18.04: explain why a severity differs between two reporting sources (with duplicate & resolved)', () => {
  const scan = syntheticReport();
  const secondary = new Map([
    [
      'CVE-2026-1001',
      {
        source_name: 'NVD',
        severity: 'critical' as const,
        cvss_version: '3.1',
        cvss_score: 9.8,
        cvss_vector: 'CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H',
      },
    ],
    [
      'CVE-2026-2002',
      {
        source_name: 'GHSA',
        severity: 'high' as const,
        cvss_version: '4.0',
        cvss_score: 7.5,
        vendor_note: 'GHSA scores public parser inputs as High',
      },
    ],
  ]);
  const primary = new Map([
    [
      'fp-open',
      {
        source_name: 'Trivy',
        severity: 'high' as const,
        cvss_version: '3.1',
        cvss_score: 7.4,
        cvss_vector: 'CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:H/I:H/A:N',
      },
    ],
  ]);

  const explanations = explainSeverityDivergences(scan, secondary, primary);
  assert.equal(explanations.length, 3);

  const open = explanations.find((e) => e.trace.finding_fingerprint === 'fp-open')!;
  assert.equal(open.differs, true);
  assert.equal(open.trace.report_id, 'scan-p5-synthetic-001');
  assert.ok(open.causes.includes('runtime_mitigation_downgrade'));
  assert.ok(open.causes.includes('cvss_vector_metric_difference'));

  const dup = explanations.find((e) => e.trace.finding_fingerprint === 'fp-dup')!;
  assert.equal(dup.trace.disposition, 'duplicate');
  assert.equal(dup.trace.duplicate_of, 'fp-open');

  const resolved = explanations.find((e) => e.trace.finding_fingerprint === 'fp-resolved')!;
  assert.equal(resolved.trace.disposition, 'resolved');
  assert.equal(resolved.differs, true);
});

test('OT-18.05: show when a waiver applies to multiple dependency versions', () => {
  const scan = syntheticReport();
  const matches = detectMultiVersionWaivers(scan, [
    {
      waiver_id: 'waiver-lodash-all',
      source_file: '.ottoignore',
      rule: 'CVE-2026-1001',
      package_name: 'lodash',
      pinned_version: null,
      justification: 'Sanitizer blocks prototype keys',
      author: 'alice@acme.test',
      expires_at: '2026-12-23T00:00:00Z',
    },
  ]);

  assert.equal(matches.length, 1);
  assert.equal(matches[0].distinct_version_count, 2);
  assert.equal(matches[0].version_unpinned, true);
  assert.deepEqual(
    matches[0].matched_versions.map((v) => v.installed_version),
    ['4.17.19', '4.17.20'],
  );
  assert.equal(matches[0].matched_versions[0].traces[0].report_id, 'scan-p5-synthetic-001');
  assert.equal(matches[0].matched_versions[1].traces[0].disposition, 'duplicate');
  assert.equal(matches[0].matched_versions[1].traces[0].duplicate_of, 'fp-open');
});

test('OT-18.06: notify owners before a temporary exception expires', () => {
  const scan = syntheticReport();
  const notes = planExpiryNotifications(
    scan,
    '2026-12-20T18:00:00Z',
    7,
    new Map(),
    'repo-maintainer@acme.test',
  );

  assert.equal(notes.length, 3);
  assert.equal(notes[0].trace.finding_fingerprint, 'fp-waived');
  assert.equal(notes[0].urgency, 'critical_24h');
  assert.equal(notes[0].recipient, 'carol@acme.test');

  const resolvedNote = notes.find((n) => n.trace.finding_fingerprint === 'fp-resolved')!;
  assert.equal(resolvedNote.trace.disposition, 'resolved');
  assert.equal(resolvedNote.retire_instead_of_renew, true);

  const dupNote = notes.find((n) => n.trace.finding_fingerprint === 'fp-dup')!;
  assert.equal(dupNote.trace.disposition, 'duplicate');
  assert.equal(dupNote.trace.duplicate_of, 'fp-open');
});

test('OT-18.07: flag suppressions orphaned by package removal', () => {
  const scan = syntheticReport();
  const orphaned = detectOrphanedSuppressions(
    scan,
    [
      {
        suppression_id: 'sup-legacy',
        source_file: '.ottoignore',
        line: 12,
        package_name: 'legacy-parser',
        rule: 'CVE-2026-2002',
        justification: 'Temporary waiver before removal',
      },
      {
        suppression_id: 'sup-lodash',
        source_file: '.ottoignore',
        line: 20,
        package_name: 'lodash',
        rule: 'CVE-2026-1001',
        justification: 'Active waiver',
      },
    ],
    new Set(['lodash', 'direct-http']),
  );

  assert.equal(orphaned.length, 1);
  assert.equal(orphaned[0].removed_package, 'legacy-parser');
  assert.equal(orphaned[0].historical_traces.length, 1);
  assert.equal(orphaned[0].historical_traces[0].report_id, 'scan-p5-synthetic-001');
  assert.equal(orphaned[0].historical_traces[0].disposition, 'resolved');
});

test('OT-18.08: separate direct maintenance responsibilities from transitive ones', () => {
  const scan = syntheticReport();
  const breakdown = separateDirectAndTransitive(scan, new Set(['direct-http']));

  assert.equal(breakdown.direct.length, 1);
  assert.equal(breakdown.direct[0].trace.finding_fingerprint, 'fp-waived');

  const openTrans = breakdown.transitive.find((e) => e.trace.finding_fingerprint === 'fp-open')!;
  assert.equal(openTrans.direct_parent, 'express');
  const dupTrans = breakdown.transitive.find((e) => e.trace.finding_fingerprint === 'fp-dup')!;
  assert.equal(dupTrans.trace.disposition, 'duplicate');
  const resTrans = breakdown.transitive.find((e) => e.trace.finding_fingerprint === 'fp-resolved')!;
  assert.equal(resTrans.trace.disposition, 'resolved');
});

test('OT-18.09: map each affected package to its owning workspace', () => {
  const scan = syntheticReport();
  const mapped = mapPackagesToWorkspaces(scan, syntheticWorkspaces());

  const api = mapped.find((w) => w.workspace_id === 'ws-api')!;
  assert.equal(api.owner_team, 'api-team');
  assert.deepEqual(api.affected_packages, ['lodash']);
  assert.equal(api.traces.length, 2);
  assert.ok(api.traces.some((t) => t.disposition === 'duplicate' && t.duplicate_of === 'fp-open'));

  const web = mapped.find((w) => w.workspace_id === 'ws-web')!;
  assert.equal(web.owner_team, 'web-team');
  assert.equal(web.traces[0].disposition, 'resolved');
});

test('OT-18.10: preview affected builds before changing a shared version constraint', () => {
  const scan = syntheticReport();
  const preview = previewSharedConstraintChange(
    scan,
    syntheticWorkspaces(),
    'lodash',
    '^4.17.19',
    '^5.0.0',
  );

  assert.equal(preview.semver_risk, 'major_breaking');
  assert.deepEqual(preview.affected_workspaces, ['ws-api', 'ws-shared', 'ws-web']);
  assert.ok(preview.affected_build_targets.includes('web:bundle'));
  assert.equal(preview.impacted_traces.length, 2);
  assert.ok(preview.impacted_traces.some((t) => t.disposition === 'duplicate'));
});

test('OT-18.11: group remediation suggestions by compatible upgrade sets', () => {
  const scan = syntheticReport();
  const sets = groupCompatibleUpgradeSets(scan);

  const lodash = sets.find((s) => s.package_name === 'lodash')!;
  assert.equal(lodash.recommended_version, '4.17.21');
  assert.equal(lodash.semver_risk, 'patch');
  assert.equal(lodash.actionable_traces.length, 1);
  assert.equal(lodash.duplicate_traces.length, 1);
  assert.equal(lodash.duplicate_traces[0].duplicate_of, 'fp-open');

  const legacy = sets.find((s) => s.package_name === 'legacy-parser')!;
  assert.equal(legacy.resolved_traces.length, 1);
  assert.equal(legacy.actionable_traces.length, 0);
});

test('OT-18.12: estimate downstream test scope for a proposed dependency update', () => {
  const scan = syntheticReport();
  const scope = estimateDownstreamTestScope(
    scan,
    syntheticWorkspaces(),
    'direct-http',
    '2.9.0',
    '3.0.1',
  );

  assert.equal(scope.semver_risk, 'major_breaking');
  assert.equal(scope.blast_radius, 'broad');
  assert.deepEqual(scope.directly_affected_workspaces, ['ws-shared']);
  assert.deepEqual(scope.transitively_affected_workspaces, ['ws-api', 'ws-web']);
  assert.equal(scope.recommended_test_commands.length, 3);
  assert.equal(scope.traces[0].report_id, 'scan-p5-synthetic-001');
});

test('OT-18.13: show license decisions inherited from parent packages', () => {
  const scan = syntheticReport();
  const inherited = traceInheritedLicenseDecisions(
    scan,
    [
      {
        package_name: 'express',
        spdx_id: 'MIT',
        decision: 'allowed',
        decided_by: 'legal-team',
        rationale: 'Permissive MIT approved for web services',
      },
    ],
    new Map([['lodash', ['api', 'express', 'lodash']]]),
  );

  assert.equal(inherited.length, 2);
  assert.equal(inherited[0].inherited_from, 'express');
  assert.equal(inherited[0].locally_overridden, false);
  assert.ok(inherited.some((i) => i.trace.disposition === 'duplicate'));
});

test('OT-18.14: expose incomplete manifests behind a partial inventory', () => {
  const scan = syntheticReport();
  const inv = exposeIncompleteManifests(scan, [
    {
      workspace: 'ws-api',
      manifest_path: 'packages/api/package.json',
      lockfile_path: 'packages/api/package-lock.json',
      lockfile_present: true,
      parsed_ok: true,
    },
    {
      workspace: 'ws-web',
      manifest_path: 'packages/web/package.json',
      lockfile_path: 'packages/web/package-lock.json',
      lockfile_present: false,
      parsed_ok: true,
      unpinned_specs: ['legacy-parser@*'],
    },
  ]);

  assert.equal(inv.complete, false);
  assert.equal(inv.coverage_percent, 50);
  assert.ok(inv.issues.some((i) => i.kind === 'missing_lockfile'));
  assert.ok(inv.issues.some((i) => i.kind === 'unpinned_dependency_range'));
  assert.ok(inv.issues.some((i) => i.kind === 'skipped_or_failed_scanner'));
  assert.equal(inv.affected_traces.length, 4);
  assert.ok(inv.affected_traces.some((t) => t.disposition === 'resolved'));
});

test('OT-18.15: display the database snapshot date used by a saved report', () => {
  const scan = syntheticReport();
  const snaps = extractDatabaseSnapshots(scan, 72);

  assert.equal(snaps.any_snapshot_recorded, true);
  assert.equal(snaps.any_stale, true);
  assert.equal(snaps.engines[0].db_snapshot_date, '2026-12-10T00:00:00Z');
  assert.equal(snaps.engines[0].age_hours_at_report, 258);
  assert.equal(snaps.engines[0].traces.length, 4);
  assert.ok(snaps.engines[0].traces.some((t) => t.disposition === 'duplicate'));
  assert.ok(snaps.engines[0].traces.some((t) => t.disposition === 'resolved'));
});

test('OT-18.16: distinguish unavailable reachability data from confirmed lack of use', () => {
  const scan = syntheticReport();
  const assessed = assessReachabilityCertainty(scan);

  const open = assessed.find((a) => a.trace.finding_fingerprint === 'fp-open')!;
  assert.equal(open.certainty, 'reachability_unavailable');
  assert.equal(open.confirmed_unused, false);

  const dup = assessed.find((a) => a.trace.finding_fingerprint === 'fp-dup')!;
  assert.equal(dup.certainty, 'confirmed_not_used');
  assert.equal(dup.confirmed_unused, true);
  assert.equal(dup.trace.disposition, 'duplicate');

  const resolved = assessed.find((a) => a.trace.finding_fingerprint === 'fp-resolved')!;
  assert.equal(resolved.certainty, 'reachability_unavailable');
  assert.equal(resolved.confirmed_unused, false);

  const waived = assessed.find((a) => a.trace.finding_fingerprint === 'fp-waived')!;
  assert.equal(waived.certainty, 'confirmed_reachable');
});

test('OT-18.17: route unresolved ownership to the repository maintainer', () => {
  const scan = syntheticReport();
  const routed = routeUnresolvedOwnership(
    scan,
    [
      { path_prefix: 'packages/api', owner: '@api-team', active: true },
      { path_prefix: 'packages/web', owner: '@former-web-owner', active: false },
    ],
    '@repo-maintainer',
  );

  const api = routed.find((r) => r.trace.finding_fingerprint === 'fp-open')!;
  assert.equal(api.assigned_owner, '@api-team');
  assert.equal(api.routed_to_maintainer, false);

  const web = routed.find((r) => r.trace.finding_fingerprint === 'fp-resolved')!;
  assert.equal(web.assigned_owner, '@repo-maintainer');
  assert.equal(web.routed_to_maintainer, true);
  assert.equal(web.trace.disposition, 'resolved');

  const shared = routed.find((r) => r.trace.finding_fingerprint === 'fp-waived')!;
  assert.equal(shared.assigned_owner, '@repo-maintainer');
  assert.equal(shared.routed_to_maintainer, true);
});

test('OT-18.18: track time from confirmed issue to verified resolution', () => {
  const scan = syntheticReport();
  const summary = trackResolutionTimelines(
    scan,
    [
      {
        finding_fingerprint: 'fp-open',
        first_detected_at: '2026-12-15T18:00:00Z',
        confirmed_at: '2026-12-16T18:00:00Z',
        verified_resolved_at: null,
        resolution_verified: false,
      },
      {
        finding_fingerprint: 'fp-resolved',
        first_detected_at: '2026-12-10T18:00:00Z',
        confirmed_at: '2026-12-11T18:00:00Z',
        verified_resolved_at: '2026-12-13T18:00:00Z',
        resolution_verified: true,
      },
    ],
    '2026-12-20T18:00:00Z',
    7 * 86_400,
  );

  assert.equal(summary.verified_resolved_count, 1);
  assert.equal(summary.open_confirmed_count, 1);
  assert.equal(summary.median_confirmed_to_verified_secs, 2 * 86_400);

  const dup = summary.entries.find((e) => e.trace.finding_fingerprint === 'fp-dup')!;
  assert.equal(dup.trace.disposition, 'duplicate');
  assert.equal(dup.elapsed_open_since_confirmed_secs, 4 * 86_400);
});

test('OT-18.19: highlight reports created against uncommitted changes', () => {
  const scan = syntheticReport();
  const assessment = assessUncommittedReport(scan);

  assert.equal(assessment.has_uncommitted_changes, true);
  assert.equal(assessment.eligible_for_clean_release_proof, false);
  assert.deepEqual(assessment.dirty_branches, ['feat/security-pass5']);
  assert.equal(assessment.traces.length, 4);
  assert.ok(assessment.traces.some((t) => t.disposition === 'duplicate'));
  assert.ok(assessment.traces.some((t) => t.disposition === 'resolved'));
});

test('OT-18.20: preview data removed from a sanitized report export', () => {
  const scan = syntheticReport();
  const preview = previewSanitizedExport(scan);

  assert.ok(preview.total_removed > 0);
  assert.ok(preview.removed_items.some((i) => i.category === 'workstation_path'));
  assert.ok(preview.removed_items.some((i) => i.category === 'secret_or_credential'));
  assert.ok(preview.removed_items.some((i) => i.category === 'reviewer_identity_or_note'));
  assert.ok(preview.removed_items.some((i) => i.category === 'internal_repository_uri'));
  const serialized = JSON.stringify(preview.sanitized_payload);
  assert.ok(!serialized.includes('/Users/dev/acme-monorepo'));
  assert.ok(!serialized.includes('ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890'));
  assert.ok(preview.sanitized_payload.findings.some((f) => f.disposition === 'duplicate' && f.duplicate_of === 'fp-open'));
  assert.ok(preview.sanitized_payload.findings.some((f) => f.disposition === 'resolved'));
});

test('OT-18.21: keep evidence links valid after moving a repository', () => {
  const scan = syntheticReport();
  const links = relocateEvidenceLinks(scan, [
    {
      old_root: '/Users/dev/acme-monorepo',
      new_root: '/srv/workspaces/acme-platform',
      old_repo_uri: 'https://git.internal.local/acme/monorepo.git',
      new_repo_uri: 'https://github.com/acme-org/acme-platform',
    },
  ]);

  assert.equal(links.length, 4);
  assert.ok(links.every((l) => l.valid));
  const open = links.find((l) => l.trace.finding_fingerprint === 'fp-open')!;
  assert.equal(open.relocated_root, '/srv/workspaces/acme-platform');
  assert.equal(
    open.permalink,
    `https://github.com/acme-org/acme-platform/blob/${'a'.repeat(40)}/packages/api/package-lock.json#L120`,
  );
  assert.ok(links.some((l) => l.trace.disposition === 'duplicate' && l.valid));
  assert.ok(links.some((l) => l.trace.disposition === 'resolved' && l.valid));
});

test('OT-18.22: compare policy outcomes under a proposed threshold change', () => {
  const scan = syntheticReport();
  const cmp = comparePolicyThresholds(
    scan,
    { name: 'current', max_critical: 0, max_high: 2, max_medium: 5, max_open: 5 },
    { name: 'proposed-strict', max_critical: 0, max_high: 0, max_medium: 5, max_open: 5 },
  );

  assert.equal(cmp.current.passed, true);
  assert.equal(cmp.proposed.passed, false);
  assert.equal(cmp.outcome_changed, true);
  assert.equal(cmp.transition, 'pass_to_fail');
  assert.deepEqual(cmp.newly_failing_metrics, ['max_high']);
  assert.equal(cmp.proposed.counted_traces.length, 1);
  assert.equal(cmp.proposed.counted_traces[0].finding_fingerprint, 'fp-open');
  assert.ok(cmp.proposed.excluded_traces.some((t) => t.disposition === 'duplicate'));
  assert.ok(cmp.proposed.excluded_traces.some((t) => t.disposition === 'resolved'));
});

test('OT-18.23: show which exceptions changed the CI exit result', () => {
  const scan = syntheticReport();
  const impact = identifyDecisiveExceptions(scan, {
    name: 'release-gate',
    max_critical: 0,
    max_high: 2,
  });

  assert.equal(impact.exit_code_without_exceptions, 1);
  assert.equal(impact.exit_code_with_exceptions, 0);
  assert.equal(impact.exit_result_changed, true);
  assert.equal(impact.decisive_exceptions.length, 1);
  assert.equal(impact.decisive_exceptions[0].trace.finding_fingerprint, 'fp-waived');
  assert.deepEqual(impact.decisive_exceptions[0].flipped_metrics, ['max_critical']);
});

test('OT-18.24: record reviewer confidence independently from impact severity', () => {
  const scan = syntheticReport();
  const assessed = recordReviewerConfidence(scan, [
    {
      finding_fingerprint: 'fp-open',
      reviewer_confidence: 'low',
      reviewer: 'sec-reviewer@acme.test',
      recorded_at: '2026-12-20T18:10:00Z',
      rationale: 'Needs runtime verification',
    },
    {
      finding_fingerprint: 'fp-dup',
      reviewer_confidence: 'high',
      reviewer: 'sec-reviewer@acme.test',
      recorded_at: '2026-12-20T18:11:00Z',
      rationale: 'Confirmed duplicate',
    },
    {
      finding_fingerprint: 'fp-resolved',
      reviewer_confidence: 'high',
      reviewer: 'sec-reviewer@acme.test',
      recorded_at: '2026-12-20T18:12:00Z',
      rationale: 'Verified fix in PR #42',
    },
  ]);

  assert.equal(assessed.length, 3);
  const open = assessed.find((a) => a.trace.finding_fingerprint === 'fp-open')!;
  assert.equal(open.impact_severity, 'high');
  assert.equal(open.reviewer_confidence, 'low');
  assert.equal(scan.findings[0].severity, 'high');
});

test('OT-18.25: let maintainers attach internal remediation guidance to repeated issues', () => {
  const scan = syntheticReport();
  const matched = attachInternalRemediationGuidance(scan, [
    {
      guidance_id: 'guide-proto-pollution',
      title: 'Use @acme/safe-merge instead of lodash.merge',
      match_cwe: 'CWE-1321',
      match_package: 'lodash',
      owner_team: 'appsec',
      author: 'staff-sec@acme.test',
      updated_at: '2026-12-19T12:00:00Z',
      steps: [
        'Replace lodash.merge with @acme/safe-merge',
        'Pin lodash >= 4.17.21 in root overrides',
      ],
      approved_alternative: '@acme/safe-merge@^2.0.0',
    },
  ]);

  assert.equal(matched.length, 1);
  assert.equal(matched[0].occurrence_count, 2);
  assert.equal(matched[0].open_count, 1);
  assert.equal(matched[0].duplicate_count, 1);
  assert.ok(
    matched[0].traces.some(
      (t) => t.finding_fingerprint === 'fp-dup' && t.duplicate_of === 'fp-open',
    ),
  );
});

test('Unified buildReportQualitySnapshot aggregates Pass 5 signals on live scan detail', () => {
  const report = syntheticReport();
  report.scan.workspaces = syntheticWorkspaces();
  report.scan.installed_packages = ['lodash', 'direct-http'];
  const snap = buildReportQualitySnapshot(report, '2026-12-20T18:00:00Z');
  assert.equal(snap.uncommitted.has_uncommitted_changes, true);
  assert.equal(snap.dbSnapshots.any_snapshot_recorded, true);
  assert.equal(snap.reachability.length, 4);
  // OT-18.04: fp-open adjusted severity divergence is automatically explained in snapshot.
  assert.ok(snap.severityDivergences.some((d) => d.trace.finding_fingerprint === 'fp-open' && d.differs));
  // OT-18.05: single-occurrence inline suppression on fp-dup is NOT over-promoted to unsuppressed fp-open.
  assert.equal(snap.multiVersionWaivers.length, 0);
  // OT-18.06: expiring exceptions present.
  assert.equal(snap.expiringExceptions.length, 3);
  // OT-18.07: orphaned legacy-parser suppression flagged ONLY against recorded installed_packages inventory.
  assert.equal(snap.orphanedSuppressions.length, 1);
  assert.equal(snap.orphanedSuppressions[0].removed_package, 'legacy-parser');
  // OT-18.08: per-copy chains classify direct (1), transitive (2), and unknown (1 for reachability: null).
  assert.equal(snap.responsibilities.direct.length, 1);
  assert.equal(snap.responsibilities.transitive.length, 2);
  assert.equal(snap.responsibilities.unknown.length, 1);
  // OT-18.09: real recorded workspace ownership maps packages/shared to platform-team.
  assert.equal(snap.workspaceOwnership.length, 3);
  assert.equal(
    snap.workspaceOwnership.find((w) => w.workspace_id === 'ws-shared')?.owner_team,
    'platform-team',
  );
  assert.equal(snap.upgradeSets.length, 3);
  assert.ok(snap.sanitizedPreview.total_removed > 6);
});

test('OT-18.06 Round 2: sub-hour expiry is NOT marked expired and isolated sink delivers reminders without modal', () => {
  const scan = syntheticReport();
  const delivered: ExpiryNotification[] = [];
  const dedup = new Set<string>();

  // 30 minutes before fp-waived expiry (2026-12-21T12:00:00Z).
  const first = dispatchDueExpiryNotifications(
    scan,
    { notify: (n) => delivered.push(n) },
    {
      nowIso: '2026-12-21T11:30:00Z',
      leadDays: 7,
      ownerByFingerprint: new Map([['fp-waived', 'sec-oncall@acme.test']]),
      fallbackMaintainer: 'repo-maintainer@acme.test',
      deliveredKeys: dedup,
    },
  );

  assert.equal(first.length, 3);
  const waived = delivered.find((n) => n.trace.finding_fingerprint === 'fp-waived')!;
  assert.equal(waived.urgency, 'critical_24h', '30 minutes remaining must be critical_24h, not expired');
  assert.equal(waived.hours_remaining, 1);
  assert.equal(waived.recipient, 'sec-oncall@acme.test');

  // Re-running with same dedup set does not duplicate notifications.
  const second = dispatchDueExpiryNotifications(
    scan,
    { notify: (n) => delivered.push(n) },
    {
      nowIso: '2026-12-21T11:30:00Z',
      leadDays: 7,
      ownerByFingerprint: new Map([['fp-waived', 'sec-oncall@acme.test']]),
      fallbackMaintainer: 'repo-maintainer@acme.test',
      deliveredKeys: dedup,
    },
  );
  assert.equal(second.length, 0);
  assert.equal(delivered.length, 3);
});

test('OT-18.10 Round 2: finding-only workspace A propagates downstream to dependent workspace B', () => {
  const scan = syntheticReport();
  const wsChain: WorkspaceDefinition[] = [
    {
      workspace_id: 'ws-a',
      name: 'api',
      path_prefix: 'packages/api',
      owner_team: 'api-team',
      build_targets: ['api:build'],
      test_command: 'npm test -w packages/api',
      dependencies: [], // no direct declaration of lodash
    },
    {
      workspace_id: 'ws-b',
      name: 'web',
      path_prefix: 'packages/web',
      owner_team: 'web-team',
      build_targets: ['web:bundle'],
      test_command: 'npm test -w packages/web',
      dependencies: ['ws-a'],
    },
  ];
  const preview = previewSharedConstraintChange(scan, wsChain, 'lodash', '^4.17.19', '^4.17.21');
  assert.deepEqual(preview.affected_workspaces, ['ws-a', 'ws-b']);
  assert.ok(preview.affected_build_targets.includes('web:bundle'));
});

test('OT-18.11 Round 2: upgrade risk across 2.0.0 and 1.0.0 targeting 2.0.1 is identical in both input orders', () => {
  const fwd = syntheticReport();
  fwd.findings = [
    { ...fwd.findings[0], installed_version: '2.0.0', fixed_version: '2.0.1' },
    { ...fwd.findings[1], installed_version: '1.0.0', fixed_version: '2.0.1' },
  ];
  const rev = { ...fwd, findings: [...fwd.findings].reverse() };

  const setsFwd = groupCompatibleUpgradeSets(fwd);
  const setsRev = groupCompatibleUpgradeSets(rev);
  assert.deepEqual(setsFwd, setsRev);
  assert.equal(setsFwd[0].semver_risk, 'major_breaking');
  assert.equal(setsFwd[0].duplicate_traces.length, 1);
});

test('OT-18.15 Round 2: legacy run and non-DB engine never fall back to engine installation updated_at', () => {
  const legacy = syntheticReport();
  legacy.scan.engines = [
    {
      name: 'osv-scanner',
      version: {
        version: 'local',
        updated_at: '2026-12-20T18:00:00Z',
        checked_at: '2026-12-20T18:00:00Z',
      },
      metrics: { wall_ms: 100, peak_cpu_percent: 5, peak_rss_bytes: 10_000 },
      mode: 'full',
      provenance: null,
    },
    {
      name: 'opengrep',
      version: {
        version: '1.10.0',
        updated_at: '2026-12-19T12:00:00Z',
        checked_at: '2026-12-20T18:00:00Z',
      },
      metrics: { wall_ms: 200, peak_cpu_percent: 5, peak_rss_bytes: 10_000 },
      mode: 'full',
      provenance: { rule_pack_revision: 'pack-v1', db_updated_at: null, db_digest: null },
    },
  ];
  const snaps = extractDatabaseSnapshots(legacy, 72);
  assert.equal(snaps.any_snapshot_recorded, false);
  assert.equal(snaps.engines[0].db_snapshot_date, null);
  assert.equal(snaps.engines[0].engine_updated_at, '2026-12-20T18:00:00Z');
  assert.equal(snaps.engines[1].db_snapshot_date, null);
  assert.equal(snaps.engines[1].engine_updated_at, '2026-12-19T12:00:00Z');
});

test('OT-18.16 Round 2: multi-root osv-scanner failure on root B leaves root A confirmed_not_used', () => {
  const scan = syntheticReport();
  scan.scan.scanned_roots = ['/ws/root-a', '/ws/root-b'];
  scan.scan.skipped = [
    { engine: 'osv-scanner', reason: 'osv-scanner failed in /ws/root-b: exit 1', failed: true },
  ];
  const findingA = {
    ...scan.findings[1],
    fingerprint: 'fp-a',
    engine: 'osv-scanner',
    root: '/ws/root-a',
    reachability: { state: 'no_call_found' as const, steps: [], truncated: false },
  };
  const findingB = {
    ...findingA,
    fingerprint: 'fp-b',
    root: '/ws/root-b',
  };
  scan.findings = [findingA, findingB];

  const batch = assessReachabilityCertainty(scan);
  assert.equal(batch[0].certainty, 'confirmed_not_used');
  assert.equal(batch[1].certainty, 'reachability_unavailable');
  // Single shared helper used by Reachability.svelte agrees identically.
  assert.equal(
    assessFindingReachabilityCertainty(findingA, scan.scan.skipped, scan.scan.scanned_roots).certainty,
    'confirmed_not_used',
  );
  assert.equal(
    assessFindingReachabilityCertainty(findingB, scan.scan.skipped, scan.scan.scanned_roots).certainty,
    'reachability_unavailable',
  );
});

test('OT-18.18 Round 2: reversed timestamps are rejected instead of clamped to 0-second verified resolution', () => {
  const scan = syntheticReport();
  const timeline = trackResolutionTimelines(
    scan,
    [
      {
        finding_fingerprint: 'fp-resolved',
        first_detected_at: '2026-12-18T10:00:00Z',
        confirmed_at: '2026-12-19T10:00:00Z',
        verified_resolved_at: '2026-12-19T08:00:00Z',
        resolution_verified: true,
      },
    ],
    '2026-12-20T18:00:00Z',
    7 * 86_400,
  );
  assert.equal(timeline.verified_resolved_count, 0);
  assert.equal(timeline.unverified_closure_count, 1);
  assert.equal(timeline.entries[0].resolution_verified, false);
  assert.equal(timeline.entries[0].confirmed_to_verified_secs, null);
});

test('OT-18.19 Round 2: unavailable working-tree status is explicit and never certified clean', () => {
  const scan = syntheticReport();
  scan.scan.vcs_provenance = [
    {
      repository_uri: 'https://github.com/acme/monorepo',
      revision_id: 'a'.repeat(40),
      branch: 'main',
      dirty: false,
      dirty_status: 'unavailable',
    },
  ];
  const assessment = assessUncommittedReport(scan);
  assert.equal(assessment.working_tree_status, 'unavailable');
  assert.equal(assessment.has_uncommitted_changes, false);
  assert.equal(assessment.eligible_for_clean_release_proof, false);
});

test('OT-18.20 Round 2: sanitized download serialization matches exact preview payload with all >6 removals and dispositions', () => {
  const scan = syntheticReport();
  const preview = previewSanitizedExport(scan);
  assert.ok(preview.removed_items.length > 6, 'fixture produces more than 6 removals');
  assert.ok(
    preview.removed_items.some((r) => r.field_path === 'annotations.suppressions[fp-resolved]'),
    'resolved item suppression note must be inspectable in removals',
  );
  const downloaded = JSON.parse(serializeSanitizedExport(preview));
  assert.deepEqual(downloaded, preview.sanitized_payload);
  const duplicate = downloaded.findings.find(f => f.fingerprint === 'fp-dup');
  const resolved = downloaded.findings.find(f => f.fingerprint === 'fp-resolved');
  assert.ok(duplicate && resolved, 'both dispositions must be present in the export');
  assert.equal(duplicate.disposition, 'duplicate');
  assert.equal(resolved.disposition, 'resolved');
});

test('OT-18.21 Round 2: moved second root uses its own revision and rebases cross-root reachability steps per step root', () => {
  const scan = syntheticReport();
  scan.scan.scanned_roots = ['/old/repo-a', '/old/repo-b'];
  scan.scan.vcs_provenance = [
    {
      repository_uri: 'https://github.com/acme/repo-a',
      revision_id: '1'.repeat(40),
      branch: 'main',
      dirty: false,
      dirty_status: 'clean',
    },
    {
      repository_uri: 'https://github.com/acme/repo-b',
      revision_id: '2'.repeat(40),
      branch: 'main',
      dirty: false,
      dirty_status: 'clean',
    },
  ];
  scan.findings = [
    {
      ...scan.findings[0],
      root: '/old/repo-b',
      path: 'src/service.ts',
      line: 55,
      reachability: {
        state: 'called',
        steps: [
          { root_index: 0, path: 'src/caller.ts', line: 10, symbol: 'caller' },
          { root_index: 1, path: 'src/service.ts', line: 55, symbol: 'sink' },
        ],
        truncated: false,
      },
    },
  ];

  const storage = createMemoryStorage();
  const mappings = [
    {
      old_root: '/old/repo-b',
      new_root: '/new/repo-b',
      old_repo_uri: 'https://github.com/acme/repo-b',
      new_repo_uri: 'https://github.com/acme/repo-b-moved',
    },
  ];
  saveRepoMoveMappings('proj-1', mappings, storage);
  const loaded = loadRepoMoveMappings('proj-1', storage);
  const links = relocateEvidenceLinks(scan, loaded);

  assert.equal(links[0].relocated_root, '/new/repo-b');
  assert.equal(
    links[0].permalink,
    `https://github.com/acme/repo-b-moved/blob/${'2'.repeat(40)}/src/service.ts#L55`,
  );
  assert.deepEqual(links[0].relocated_step_paths, [
    '/old/repo-a/src/caller.ts',
    '/new/repo-b/src/service.ts',
  ]);
  assert.equal(applyRepoMoveMapping('/old/repo-b', loaded), '/new/repo-b');
  assert.equal(applyRepoMoveMapping('/old/repo-a', loaded), '/old/repo-a');
});

test('OT-18.22 Round 2: parsePolicyLimitInput rejects negative/typo inputs instead of silently disabling thresholds', () => {
  assert.deepEqual(parsePolicyLimitInput(''), { valid: true, value: null });
  assert.deepEqual(parsePolicyLimitInput('   '), { valid: true, value: null });
  assert.deepEqual(parsePolicyLimitInput('0'), { valid: true, value: 0 });
  assert.deepEqual(parsePolicyLimitInput('42'), { valid: true, value: 42 });
  assert.equal(parsePolicyLimitInput('-1').valid, false);
  assert.equal(parsePolicyLimitInput('abc').valid, false);
  assert.equal(parsePolicyLimitInput('1.5').valid, false);
  assert.equal(parsePolicyLimitInput('9999999999999999999999').valid, false);
});

test('OT-18.23 Round 2: CI review-status exception audit matches ui/scripts/security-review-status.mjs', () => {
  const scan = syntheticReport();
  // Remove skipped engine so CI evaluates policy rather than exiting 2 (incomplete).
  scan.scan.skipped = [];
  const policy = { max_open: 1 };
  const audit = identifyCiReviewExceptionImpact(scan, policy);

  assert.equal(audit.mode, 'actual_ci_review_policy');
  assert.equal(audit.exit_code_with_exceptions, 0);
  assert.equal(audit.exit_code_without_exceptions, 1);
  assert.equal(audit.exit_result_changed, true);
  assert.ok(audit.decisive_exceptions.some((d) => d.trace.finding_fingerprint === 'fp-waived'));

  // Run the REAL CI evaluator script to assert exact parity on saved counts.
  const dir = mkdtempSync(join(tmpdir(), 'otto-ci-parity-'));
  try {
    const countsWith = computeSavedReviewCounts(scan, true);
    const countsFile = join(dir, 'counts.json');
    const policyFile = join(dir, 'policy.json');
    writeFileSync(countsFile, JSON.stringify(countsWith));
    writeFileSync(policyFile, JSON.stringify({ version: 1, max_open: 1 }));
    const stdout = execFileSync(
      process.execPath,
      ['scripts/security-review-status.mjs', '--policy', policyFile, countsFile],
      { encoding: 'utf8' },
    );
    const cliResult = JSON.parse(stdout);
    const localEval = evaluateCiReviewStatusPolicy(countsWith, policy);
    assert.equal(cliResult.status, localEval.status);
    assert.deepEqual(cliResult.counts, {
      total: countsWith.total,
      open: countsWith.open,
      in_progress: countsWith.in_progress,
      not_relevant: countsWith.not_relevant,
      false_positives: countsWith.false_positives,
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }

  // Incomplete scan exits 2 (matching security-review-status.mjs).
  const incompleteScan = syntheticReport();
  const incompleteAudit = identifyCiReviewExceptionImpact(incompleteScan, policy);
  assert.equal(incompleteAudit.exit_code_with_exceptions, 2);
  assert.equal(incompleteAudit.with_exceptions.status, 'incomplete');
});

test('OT-18.24 & OT-18.25 Round 2: reviewer confidence and reusable guidance persist across close/reopen', () => {
  const scan = syntheticReport();
  const storage = createMemoryStorage();

  // Record low confidence on high-severity fp-open and persist.
  saveReviewerConfidence(
    scan.scan.id,
    [
      {
        finding_fingerprint: 'fp-open',
        reviewer_confidence: 'low',
        reviewer: 'reviewer@acme.test',
        recorded_at: '2026-12-20T18:10:00Z',
        rationale: 'Needs runtime verification',
      },
    ],
    storage,
  );
  // Simulate closing and reopening ReportQualityModal by loading fresh from storage.
  const reloadedConf = recordReviewerConfidence(
    scan,
    loadReviewerConfidence(scan.scan.id, storage),
  );
  assert.equal(reloadedConf.length, 1);
  assert.equal(reloadedConf[0].reviewer_confidence, 'low');
  assert.equal(reloadedConf[0].impact_severity, 'high');
  assert.equal(reloadedConf[0].rationale, 'Needs runtime verification');

  // Attach internal guidance matching both lodash occurrences and persist.
  saveInternalGuidance(
    'proj-acme',
    [
      {
        guidance_id: 'guide-lodash',
        title: 'Use @acme/safe-merge',
        match_rule: 'CVE-2026-1001',
        match_package: 'lodash',
        owner_team: 'appsec',
        author: 'maintainer',
        updated_at: '2026-12-20T18:15:00Z',
        steps: [
          'Replace lodash.merge with @acme/safe-merge',
          'Pin lodash >= 4.17.21',
        ],
        approved_alternative: '@acme/safe-merge@^2.0.0',
      },
    ],
    storage,
  );
  // Reload after close/reopen and verify steps + both copies (open & duplicate).
  const reloadedGuide = attachInternalRemediationGuidance(
    scan,
    loadInternalGuidance('proj-acme', storage),
  );
  assert.equal(reloadedGuide.length, 1);
  assert.equal(reloadedGuide[0].occurrence_count, 2);
  assert.deepEqual(reloadedGuide[0].guidance.steps, [
    'Replace lodash.merge with @acme/safe-merge',
    'Pin lodash >= 4.17.21',
  ]);
  assert.ok(reloadedGuide[0].traces.some((t) => t.finding_fingerprint === 'fp-open'));
  assert.ok(
    reloadedGuide[0].traces.some(
      (t) => t.finding_fingerprint === 'fp-dup' && t.duplicate_of === 'fp-open',
    ),
  );
});

// ---------------------------------------------------------------------------
// Post-Round-2 Regression Tests (OT-18.05 .. OT-18.23)
// ---------------------------------------------------------------------------

test('OT-18.05 Post-R2: path-scoped waiver in packages/api NEVER matches unsuppressed packages/web copy', () => {
  const scan = syntheticReport();
  scan.findings = [
    {
      ...scan.findings[0],
      fingerprint: 'fp-api-lodash',
      path: 'packages/api/package-lock.json',
      installed_version: '4.17.19',
      suppressions: [
        {
          kind: 'inSource',
          status: 'accepted',
          justification: 'Scoped API exception',
          source_file: 'packages/api/.ottoignore',
          author: 'alice@acme.test',
        },
      ],
    },
    {
      ...scan.findings[1],
      fingerprint: 'fp-web-lodash',
      path: 'packages/web/package-lock.json',
      installed_version: '4.17.20',
      suppressions: [],
    },
  ];
  scan.annotations = {
    outcomes: {},
    existing: [],
    baseline: [],
    suppressions: {},
    false_positives: [],
    in_progress: {},
  };

  // Inline exception on packages/api must NOT be promoted to match packages/web.
  assert.equal(detectMultiVersionWaivers(scan, []).length, 0);

  // Persisted explicit waiver scoped to packages/api must NOT match packages/web.
  const storage = createMemoryStorage();
  saveConfiguredWaivers(
    'proj-scope',
    [
      {
        waiver_id: 'waiver-api-only',
        source_file: 'packages/api/.ottoignore',
        rule: 'CVE-2026-1001',
        package_name: 'lodash',
        path_prefix: 'packages/api',
        pinned_version: null,
        justification: 'API-only waiver',
      },
    ],
    storage,
  );
  const waivers = loadConfiguredWaivers('proj-scope', storage);
  assert.equal(detectMultiVersionWaivers(scan, waivers).length, 0);

  // Adding a second version INSIDE packages/api DOES match the packages/api waiver (2 versions, excluding web).
  scan.findings.push({
    ...scan.findings[0],
    fingerprint: 'fp-api-lodash-2',
    path: 'packages/api/sub/package-lock.json',
    installed_version: '4.17.18',
    suppressions: [],
  });
  const matches = detectMultiVersionWaivers(scan, waivers);
  assert.equal(matches.length, 1);
  assert.deepEqual(
    matches[0].matched_versions.map((v) => v.installed_version),
    ['4.17.18', '4.17.19'],
  );
});

test('OT-18.06 Post-R2: distinct owner vs viewer routing and closed-report clock monitor', () => {
  const scan = syntheticReport();
  const storage = createMemoryStorage();
  saveTrackedExpiryScan('proj-clock', scan, storage);

  const ownerInbox = new Map<string, ExpiryNotification[]>();
  const viewerToasts: ExpiryNotification[] = [];

  // Viewer is reviewer@acme.test; owner of fp-waived is carol@acme.test.
  const sink = createOwnerRoutedExpirySink({
    viewerIdentity: 'reviewer@acme.test',
    onOwnerDispatch: (recipient, note) => {
      const list = ownerInbox.get(recipient) ?? [];
      list.push(note);
      ownerInbox.set(recipient, list);
      enqueueOwnerNotification(
        {
          id: `${note.trace.report_id}:${note.trace.finding_fingerprint}:${note.expires_at}:${note.urgency}`,
          recipient,
          viewer: 'reviewer@acme.test',
          channel: 'owner_inbox',
          delivered_at: '2026-12-21T11:30:00Z',
          report_id: note.trace.report_id,
          finding_fingerprint: note.trace.finding_fingerprint,
          rule: note.trace.rule,
          expires_at: note.expires_at,
          urgency: note.urgency,
          message: note.message,
          acknowledged: false,
        },
        storage,
      );
    },
    onViewerToast: (note) => viewerToasts.push(note),
  });

  // Simulated clock & timer while report is closed.
  let currentMs = Date.parse('2026-12-01T00:00:00Z'); // > 14 days before any expiry
  let scheduledFn: (() => void) | null = null;
  let stopped = false;

  const handle = startExpiryReminderMonitor({
    getScans: () => loadTrackedExpiryScans('proj-clock', storage),
    sink,
    now: () => currentMs,
    leadDays: 7,
    intervalMs: 60_000,
    schedule: (fn) => {
      scheduledFn = fn;
      return 1;
    },
    cancel: () => {
      stopped = true;
    },
  });

  assert.equal(ownerInbox.size, 0);
  assert.equal(viewerToasts.length, 0);

  // Advance clock to 30 minutes before carol's fp-waived expiry (2026-12-21T12:00:00Z).
  currentMs = Date.parse('2026-12-21T11:30:00Z');
  scheduledFn!();

  // Carol receives her critical_24h notification in her own inbox; unrelated viewer gets ZERO toasts.
  assert.equal(viewerToasts.length, 0, 'unrelated viewer must not receive another owner toast');
  const carolNotes = ownerInbox.get('carol@acme.test') ?? [];
  assert.equal(carolNotes.length, 1);
  assert.equal(carolNotes[0].urgency, 'critical_24h');
  assert.equal(loadOwnerNotifications('carol@acme.test', storage).length, 1);

  // When Carol herself is the active viewer, she DOES receive the viewer toast too.
  const carolViewerToasts: ExpiryNotification[] = [];
  const carolSink = createOwnerRoutedExpirySink({
    viewerIdentity: 'carol@acme.test',
    onOwnerDispatch: () => {},
    onViewerToast: (n) => carolViewerToasts.push(n),
  });
  dispatchDueExpiryNotifications(scan, carolSink, {
    nowIso: '2026-12-21T11:30:00Z',
    leadDays: 7,
  });
  assert.equal(carolViewerToasts.length, 1);
  assert.equal(carolViewerToasts[0].recipient, 'carol@acme.test');

  handle.stop();
  assert.equal(stopped, true);
});

test('OT-18.07 Post-R2: updated-but-installed legacy-parser is NOT mislabeled orphaned', () => {
  const scan = syntheticReport();
  // Case 1: legacy-parser resolved by updating 1.4.0 -> 2.1.0 while STILL installed.
  scan.scan.installed_packages = ['lodash', 'direct-http', 'legacy-parser'];
  assert.equal(
    deriveOrphanedSuppressionsForScan(scan).length,
    0,
    'updated package still in installed inventory must never be labeled orphaned',
  );

  // Case 2: no installed package inventory recorded -> must NOT infer removal from resolved finding.
  delete scan.scan.installed_packages;
  assert.equal(
    deriveOrphanedSuppressionsForScan(scan).length,
    0,
    'absence of unresolved findings must not infer package removal',
  );

  // Case 3: legacy-parser actually removed from installed inventory -> flagged as orphaned.
  scan.scan.installed_packages = ['lodash', 'direct-http'];
  const orphaned = deriveOrphanedSuppressionsForScan(scan);
  assert.equal(orphaned.length, 1);
  assert.equal(orphaned[0].removed_package, 'legacy-parser');
});

test('OT-18.08 Post-R2: mixed direct in workspace A and transitive via Q in workspace B preserves parent and keeps unknown unclassified', () => {
  const scan = syntheticReport();
  scan.findings = [
    {
      ...scan.findings[0],
      fingerprint: 'fp-ws-a-direct',
      path: 'packages/ws-a/package-lock.json',
      package_name: 'shared-pkg',
      installed_version: '1.0.0',
      reachability: {
        state: 'called',
        steps: [
          { root_index: 0, symbol: 'ws-a@1.0.0', path: 'packages/ws-a/package.json', line: 1 },
          { root_index: 0, symbol: 'shared-pkg@1.0.0', path: 'packages/ws-a/package-lock.json', line: 20 },
        ],
        truncated: false,
      },
    },
    {
      ...scan.findings[1],
      fingerprint: 'fp-ws-b-transitive',
      path: 'packages/ws-b/package-lock.json',
      package_name: 'shared-pkg',
      installed_version: '1.0.0',
      reachability: {
        state: 'dependency_only',
        steps: [
          { root_index: 0, symbol: 'ws-b@1.0.0', path: 'packages/ws-b/package.json', line: 1 },
          { root_index: 0, symbol: 'pkg-q@2.0.0', path: 'packages/ws-b/package-lock.json', line: 10 },
          { root_index: 0, symbol: 'shared-pkg@1.0.0', path: 'packages/ws-b/package-lock.json', line: 50 },
        ],
        truncated: false,
      },
    },
    {
      ...scan.findings[2],
      fingerprint: 'fp-ws-c-unknown',
      path: 'packages/ws-c/package-lock.json',
      package_name: 'mystery-lib',
      installed_version: '0.5.0',
      reachability: null,
    },
  ];
  scan.annotations.outcomes = {};
  scan.annotations.suppressions = {};

  const snap = buildReportQualitySnapshot(scan, '2026-12-20T18:00:00Z');
  assert.equal(snap.responsibilities.direct.length, 1);
  assert.equal(snap.responsibilities.direct[0].trace.finding_fingerprint, 'fp-ws-a-direct');

  assert.equal(snap.responsibilities.transitive.length, 1);
  assert.equal(snap.responsibilities.transitive[0].trace.finding_fingerprint, 'fp-ws-b-transitive');
  assert.equal(snap.responsibilities.transitive[0].direct_parent, 'pkg-q');

  assert.equal(snap.responsibilities.unknown.length, 1);
  assert.equal(snap.responsibilities.unknown[0].trace.finding_fingerprint, 'fp-ws-c-unknown');
});

test('OT-18.09, OT-18.10, OT-18.12 Post-R2: real workspaces, ownership rules, unknown fallback, web:bundle and 3 test commands through snapshot defaults', () => {
  // Without recorded workspaces: ownership rules bind platform-team; unowned defaults to unknown (never shared-team/api-team) and never synthesizes fake targets/commands.
  const noWsScan = syntheticReport();
  const snapWithRules = buildReportQualitySnapshot(noWsScan, {
    nowIso: '2026-12-20T18:00:00Z',
    ownershipRules: [{ path_prefix: 'packages/shared', owner: 'platform-team', active: true }],
  });
  const sharedOwn = snapWithRules.workspaceOwnership.find((w) => w.workspace_id === 'ws-shared')!;
  assert.equal(sharedOwn.owner_team, 'platform-team');
  const apiOwn = snapWithRules.workspaceOwnership.find((w) => w.workspace_id === 'ws-api')!;
  assert.equal(apiOwn.owner_team, 'unknown', 'unowned workspace must show unknown, never api-team');
  const sharedWsNoMeta = snapWithRules.workspaces.find((w) => w.workspace_id === 'ws-shared')!;
  assert.deepEqual(sharedWsNoMeta.build_targets, []);
  assert.equal(sharedWsNoMeta.test_command, null);

  // With recorded workspaces on the report (or saved via saveWorkspaceDefinitions): modal defaults resolve web:bundle and all 3 affected test commands.
  const storage = createMemoryStorage();
  saveWorkspaceDefinitions('proj-mono', syntheticWorkspaces(), storage);
  const recordedScan = syntheticReport();
  recordedScan.scan.workspaces = loadWorkspaceDefinitions('proj-mono', storage);
  const snap = buildReportQualitySnapshot(recordedScan, '2026-12-20T18:00:00Z');

  // OT-18.10: changing lodash reaches web:bundle via snapshot workspaces.
  const constraint = previewSharedConstraintChange(
    recordedScan,
    snap.workspaces,
    'lodash',
    '^4.17.19',
    '^4.17.21',
  );
  assert.ok(constraint.affected_build_targets.includes('web:bundle'));
  assert.deepEqual(constraint.affected_workspaces, ['ws-api', 'ws-shared', 'ws-web']);

  // OT-18.12: updating direct-http reaches all 3 workspaces and all 3 real test commands via snapshot defaults.
  const testScope = estimateDownstreamTestScope(
    recordedScan,
    snap.workspaces,
    'direct-http',
    '2.9.0',
    '3.0.1',
  );
  assert.deepEqual(testScope.directly_affected_workspaces, ['ws-shared']);
  assert.deepEqual(testScope.transitively_affected_workspaces, ['ws-api', 'ws-web']);
  assert.equal(testScope.recommended_test_commands.length, 3);
});

test('OT-18.13 Post-R2: two copies of one package under different parents show distinct parent license decisions', () => {
  const scan = syntheticReport();
  scan.findings = [
    {
      ...scan.findings[0],
      fingerprint: 'fp-lodash-express',
      path: 'packages/api/package-lock.json',
      package_name: 'lodash',
      reachability: {
        state: 'dependency_only',
        steps: [
          { root_index: 0, symbol: 'api@1.0.0', path: 'packages/api/package.json', line: 1 },
          { root_index: 0, symbol: 'express@4.18.2', path: 'packages/api/package-lock.json', line: 10 },
          { root_index: 0, symbol: 'lodash@4.17.19', path: 'packages/api/package-lock.json', line: 20 },
        ],
        truncated: false,
      },
    },
    {
      ...scan.findings[1],
      fingerprint: 'fp-lodash-apollo',
      path: 'packages/web/package-lock.json',
      package_name: 'lodash',
      reachability: {
        state: 'dependency_only',
        steps: [
          { root_index: 0, symbol: 'web@1.0.0', path: 'packages/web/package.json', line: 1 },
          { root_index: 0, symbol: 'apollo@3.0.0', path: 'packages/web/package-lock.json', line: 10 },
          { root_index: 0, symbol: 'lodash@4.17.20', path: 'packages/web/package-lock.json', line: 20 },
        ],
        truncated: false,
      },
    },
    {
      ...scan.findings[2],
      fingerprint: 'fp-lodash-worker-unlinked',
      path: 'packages/worker/package-lock.json',
      package_name: 'lodash',
      reachability: null,
    },
  ];
  scan.annotations.outcomes = {};
  scan.annotations.suppressions = {};

  const snap = buildReportQualitySnapshot(scan, {
    nowIso: '2026-12-20T18:00:00Z',
    licenseDecisions: [
      {
        package_name: 'express',
        spdx_id: 'MIT',
        decision: 'allowed',
        decided_by: 'legal',
        rationale: 'MIT allowed',
      },
      {
        package_name: 'apollo',
        spdx_id: 'AGPL-3.0',
        decision: 'restricted',
        decided_by: 'legal',
        rationale: 'AGPL restricted',
      },
    ],
  });

  assert.equal(snap.inheritedLicenses.length, 2, 'worker copy without chain must not inherit api/web parent');
  const apiLic = snap.inheritedLicenses.find((l) => l.trace.finding_fingerprint === 'fp-lodash-express')!;
  const webLic = snap.inheritedLicenses.find((l) => l.trace.finding_fingerprint === 'fp-lodash-apollo')!;
  assert.equal(apiLic.inherited_from, 'express');
  assert.equal(apiLic.effective_decision, 'allowed');
  assert.equal(webLic.inherited_from, 'apollo');
  assert.equal(webLic.effective_decision, 'restricted');
});

test('OT-18.14 Post-R2: recorded report manifest health exposes missing web lockfile even with only an API finding', () => {
  const scan = syntheticReport();
  scan.scan.skipped = [];
  scan.findings = [scan.findings[0]]; // ONLY packages/api/package-lock.json finding; zero web findings.
  scan.scan.manifest_health = [
    {
      workspace: 'packages/api',
      manifest_path: 'packages/api/package.json',
      lockfile_path: 'packages/api/package-lock.json',
      lockfile_present: true,
      parsed_ok: true,
    },
    {
      workspace: 'packages/web',
      manifest_path: 'packages/web/package.json',
      lockfile_path: 'packages/web/package-lock.json',
      lockfile_present: false,
      parsed_ok: true,
    },
  ];

  const snap = buildReportQualitySnapshot(scan, '2026-12-20T18:00:00Z');
  assert.equal(snap.manifestInventory.complete, false);
  assert.equal(snap.manifestInventory.total_manifests, 2);
  assert.equal(snap.manifestInventory.coverage_percent, 50);
  assert.ok(
    snap.manifestInventory.issues.some(
      (i) => i.manifest_path === 'packages/web/package.json' && i.kind === 'missing_lockfile',
    ),
  );
});

test('OT-18.18 Post-R2: persisted confirmation and verified closure records compute 2-day interval after reopen and exclude duplicate counts', () => {
  const scan = syntheticReport();
  // Add a duplicate pointing to fp-resolved so we verify duplicates don't inflate verified_resolved_count.
  scan.findings.push({
    ...scan.findings[2],
    fingerprint: 'fp-resolved-dup',
    line: 99,
  });
  scan.annotations.outcomes ??= {};
  scan.annotations.outcomes['fp-resolved-dup'] = 'duplicate';
  scan.annotations.suppressions['fp-resolved-dup'] = 'Duplicate of fp-resolved';

  const storage = createMemoryStorage();
  recordLifecycleEvent(
    scan.scan.id,
    {
      finding_fingerprint: 'fp-resolved',
      first_detected_at: '2026-12-10T18:00:00Z',
      confirmed_at: '2026-12-11T18:00:00Z',
      verified_resolved_at: '2026-12-13T18:00:00Z',
      resolution_verified: true,
    },
    storage,
  );

  // Reopen report by loading persisted lifecycle events fresh from storage.
  const reloaded = loadLifecycleEvents(scan.scan.id, storage);
  const snap = buildReportQualitySnapshot(scan, {
    nowIso: '2026-12-20T18:00:00Z',
    lifecycles: reloaded,
  });

  assert.equal(snap.resolutionTimelines.verified_resolved_count, 1);
  assert.equal(snap.resolutionTimelines.median_confirmed_to_verified_secs, 2 * 86_400);
  const canonical = snap.resolutionTimelines.entries.find(
    (e) => e.trace.finding_fingerprint === 'fp-resolved',
  )!;
  assert.equal(canonical.resolution_verified, true);
  assert.equal(canonical.confirmed_to_verified_secs, 2 * 86_400);
  const dup = snap.resolutionTimelines.entries.find(
    (e) => e.trace.finding_fingerprint === 'fp-resolved-dup',
  )!;
  assert.equal(dup.trace.disposition, 'duplicate');
  assert.equal(dup.trace.duplicate_of, 'fp-resolved');
});

test('OT-18.19 Post-R2: mixed clean repository and unrecorded second root is never certified clean', () => {
  const scan = syntheticReport();
  scan.scan.scanned_roots = ['/ws/clean-repo', '/ws/non-git-root'];
  // Legacy/dropped provenance: only 1 clean entry for 2 scanned roots.
  scan.scan.vcs_provenance = [
    {
      repository_uri: 'https://github.com/acme/clean-repo',
      revision_id: 'a'.repeat(40),
      branch: 'main',
      dirty: false,
      dirty_status: 'clean',
    },
  ];
  const assessment = assessUncommittedReport(scan);
  assert.equal(assessment.working_tree_status, 'unavailable');
  assert.equal(assessment.eligible_for_clean_release_proof, false);

  // Explicit per-root provenance: [clean, unavailable].
  scan.scan.vcs_provenance.push({
    repository_uri: null,
    revision_id: null,
    branch: null,
    dirty: false,
    dirty_status: 'unavailable',
  });
  const explicitMixed = assessUncommittedReport(scan);
  assert.equal(explicitMixed.working_tree_status, 'unavailable');
  assert.equal(explicitMixed.eligible_for_clean_release_proof, false);
});

test('OT-18.21 Post-R2: resolveAuthorizedTraceRoots maps moved repo before filtering and retains project authorization', () => {
  const mappings = [{ old_root: '/old/repo-b', new_root: '/new/repo-b' }];
  // Project replaced /old/repo-b with /new/repo-b.
  const authorizedRoots = resolveAuthorizedTraceRoots(
    ['/old/repo-a', '/old/repo-b'],
    ['/old/repo-a', '/new/repo-b'],
    mappings,
  );
  assert.deepEqual(authorizedRoots, ['/old/repo-a', '/new/repo-b']);

  const scan = syntheticReport();
  const finding = {
    ...scan.findings[0],
    root: '/new/repo-b',
    path: 'src/service.ts',
    line: 55,
  };
  const loc = traceLocation(
    finding,
    { root_index: 1, path: 'src/service.ts', line: 55, symbol: 'sink' },
    authorizedRoots,
  );
  assert.equal(loc.root, '/new/repo-b');
  assert.ok(!loc.label.includes('Repository unavailable'));

  // Authorization guardrail: if /new/repo-b is NOT in current projectRoots, traceRoots returns null.
  const unauthorized = resolveAuthorizedTraceRoots(
    ['/old/repo-a', '/old/repo-b'],
    ['/old/repo-a'],
    mappings,
  );
  assert.deepEqual(unauthorized, ['/old/repo-a', null]);
});

test('OT-18.23 Post-R2: inline-only suppression with no review decisions counts open=1 and CI exit=1 matching daemon projection', () => {
  const scan = syntheticReport();
  scan.scan.skipped = [];
  scan.findings = [
    {
      ...scan.findings[0],
      fingerprint: 'fp-inline-only',
      suppressions: [
        {
          kind: 'inSource',
          status: 'accepted',
          justification: 'Inline .ottoignore only (no saved review decision)',
          source_file: '.ottoignore',
          author: 'dev@acme.test',
        },
      ],
    },
  ];
  scan.annotations = {
    outcomes: {},
    existing: [],
    baseline: [],
    suppressions: {},
    false_positives: [],
    in_progress: {},
  };

  // Daemon /review-status projection (crates/otto-security/src/triage/status.rs:75-78) returns open: 1, not_relevant: 0.
  const daemonExportedCounts = {
    total: 1,
    open: 1,
    in_progress: 0,
    not_relevant: 0,
    false_positives: 0,
    skipped_engines: 0,
    truncated: false,
  };

  const localCounts = computeSavedReviewCounts(scan, true);
  assert.deepEqual(localCounts, daemonExportedCounts);

  const modalAudit = identifyCiReviewExceptionImpact(scan, { max_open: 0 });
  assert.equal(modalAudit.with_exceptions.counts.open, 1);
  assert.equal(modalAudit.exit_code_with_exceptions, 1);
  assert.equal(modalAudit.exit_code_without_exceptions, 1);
  assert.equal(modalAudit.exit_result_changed, false);
  assert.equal(modalAudit.decisive_exceptions.length, 0);
  assert.equal(modalAudit.unapplied_inline_suppressions, 1);

  // Verify exact exit-code parity against real scripts/security-review-status.mjs using daemon counts.
  const dir = mkdtempSync(join(tmpdir(), 'otto-ci-inline-only-'));
  try {
    const countsFile = join(dir, 'counts.json');
    const policyFile = join(dir, 'policy.json');
    writeFileSync(countsFile, JSON.stringify(daemonExportedCounts));
    writeFileSync(policyFile, JSON.stringify({ version: 1, max_open: 0 }));
    let cliExitCode = 0;
    let cliOut = '';
    try {
      cliOut = execFileSync(
        process.execPath,
        ['scripts/security-review-status.mjs', '--policy', policyFile, countsFile],
        { encoding: 'utf8' },
      );
    } catch (err: unknown) {
      const e = err as { status?: number; stdout?: string };
      cliExitCode = e.status ?? -1;
      cliOut = e.stdout ?? '';
    }
    assert.equal(cliExitCode, 1);
    assert.equal(cliExitCode, modalAudit.exit_code_with_exceptions);
    const parsed = JSON.parse(cliOut);
    assert.equal(parsed.status, 'policy_failed');
    assert.equal(parsed.counts.open, modalAudit.with_exceptions.counts.open);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
