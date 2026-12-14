import assert from 'node:assert/strict';
import { test } from 'node:test';
import { goCoverageGap, matchEvidence, moduleOnly } from '../src/modules/ide/security/reportEvidence.ts';
import type {
  SecurityFinding, SecurityManageAction, SecurityScanDetail, SecurityScanSummary,
} from '../src/lib/api/types/ide-security.ts';
import { lookupCandidates, ReportLookup } from '../src/modules/ide/security/securityLookup.ts';
import {
  remediationDraft, reportSeries, reviewRows, reviewState, selectableIds,
} from '../src/modules/ide/security/securityReportActions.ts';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

const id = 'CVE-2099-12345';
const marker = 'private-test-value';
const fingerprint = 'a'.repeat(64);
function finding(overrides: Partial<SecurityFinding> = {}): SecurityFinding {
  return {
    fingerprint, engine: marker, check: 'vulnerability', severity: 'high',
    root: '/' + marker, path: marker, line: 42, rule: id, title: marker,
    description: marker, fix: marker, references: ['https://example.invalid/' + marker],
    package_name: marker, installed_version: marker, fixed_version: 'v2.4.1',
    cve_ids: [id], cwe_ids: ['CWE-9000'], ...overrides,
  };
}
function report(overrides: Partial<SecurityScanSummary> = {}): SecurityScanSummary {
  return {
    id: 'scan-1', status: 'completed', created_at: '2099-02-03T12:30:00Z',
    started_at: null, finished_at: null, engine: null, metrics: null, error: null,
    count: 1, trigger: 'manual', skipped: [], scanned_roots: ['/repo-a', '/repo-b'],
    engines: ['a', 'b'].map(name => ({
      name, version: { version: '1', updated_at: '', checked_at: '' },
      metrics: { wall_ms: 0, peak_cpu_percent: 0, peak_rss_bytes: 0 }, mode: 'full',
    })),
    ...overrides,
  };
}

test('lookup indexes an ID once per row and retains distinct locations and reported evidence', () => {
  const states = ['called', 'flow_reported', 'dependency_only', 'no_call_found', 'unknown'] as const;
  const rows = states.map((state, i) => finding({
    path: String(i), rule: id.toLowerCase(), cve_ids: [id, id.toLowerCase()],
    cwe_ids: ['CWE-9000', 'cwe-9000'],
    reachability: state === 'unknown' ? null : { state, steps: [], truncated: false },
  }));
  const index = new ReportLookup(rows);
  assert.equal(index.size, rows.length);
  assert.deepEqual(lookupCandidates(rows, 'id:' + id, 'called').rows, [rows[0]]);
  assert.deepEqual(lookupCandidates(rows, 'id:' + id, 'unassessed').rows, [rows[4]]);
  assert.deepEqual(lookupCandidates(rows, 'id:' + id, 'needs_review').rows, rows);
  assert.deepEqual(index.find(id), [0, 1, 2, 3, 4]);
  assert.deepEqual(index.find('cwe-9000'), [0, 1, 2, 3, 4]);
  states.forEach((state, offset) => assert.deepEqual(index.find(id.toLowerCase(), state), [offset]));
  assert.deepEqual(index.find('CWE-9001'), []);
});

test('lookup ignores ID-like text in prose and ignores malformed identifier fields', () => {
  const rows = [
    finding({ title: id, path: id, description: id, rule: 'prefix-' + id, cve_ids: undefined, cwe_ids: undefined, references: [id] }),
    finding({ rule: id + ' extra', cve_ids: [id + '/', 'CVE-1-2', 'CWE-', ''] }),
    finding({ rule: 'CWE-42', cve_ids: {}, cwe_ids: [[id], null] } as unknown as SecurityFinding),
  ];
  const index = new ReportLookup(rows);
  assert.deepEqual(index.find(id), []);
  assert.deepEqual(index.find('CWE-42', 'unknown'), [2]);
  assert.deepEqual(index.find('CVE-1-2'), []);
});

test('only exact id: queries use offsets, and a replaced report gets fresh offsets', () => {
  const hit = finding({ rule: id, cve_ids: [] });
  const other = finding({ rule: 'local.rule', cve_ids: [] });
  const rows = Object.freeze([hit, other]);
  for (const search of [id, ' id:CVE-1-2 ', 'id:' + id + ' extra', 'id:', marker]) {
    const result = lookupCandidates(rows, search);
    assert.equal(result.rows, rows);
    assert.equal(result.search, search);
  }
  const result = lookupCandidates(rows, ' ID:' + id.toLowerCase() + ' ');
  assert.equal(result.search, '');
  assert.equal(result.rows[0], hit);
  assert.deepEqual(lookupCandidates([other, hit], 'id:' + id).rows, [hit]);
  assert.deepEqual(lookupCandidates([other], 'id:' + id).rows, []);
});

test('counts use current report occurrences, PR labels take priority, selection deduplicates actionable fingerprints', () => {
  const pending = finding({ fingerprint: 'pending' });
  const dismissed = finding({ fingerprint: 'dismissed' });
  const active = finding({ fingerprint: 'active' });
  const annotations = {
    baseline: [], existing: [], suppressions: { pending: 'old', dismissed: 'accepted', gone: 'absent' },
    in_progress: { pending: { repo_id: marker, number: 42 } },
  };
  const detail: SecurityScanDetail = { scan: report(), annotations, findings: [active, pending, dismissed] };
  const { counts, suppressions } = reviewState(detail);
  assert.deepEqual(counts, { pending: 1, dismissed: 1 });
  assert.equal(suppressions.pending, 'PR #42');
  assert.equal(annotations.suppressions.pending, 'old');
  const groups = [{ findings: [pending, active] }, { findings: [dismissed, active] }];
  assert.deepEqual([...selectableIds(groups, suppressions)], ['active']);
  assert.deepEqual(reviewState({ ...detail, findings: [active] }).counts, { pending: 0, dismissed: 0 });
  const legacy = { ...annotations, in_progress: undefined };
  assert.deepEqual(reviewState({ ...detail, annotations: legacy }).counts, { pending: 0, dismissed: 2 });
  assert.deepEqual(reviewState(null).counts, { pending: 0, dismissed: 0 });
});

test('only explicit flags on current, dismissed rows count as false positives', () => {
  const detail: SecurityScanDetail = {
    scan: report(),
    findings: ['flagged', 'ordinary', 'open', 'pending'].map(fp => finding({ fingerprint: fp })),
    annotations: {
      existing: [], baseline: [],
      suppressions: { flagged: 'Reviewed', ordinary: 'false positive', gone: 'Removed', pending: 'Earlier review' },
      false_positives: ['flagged', 'flagged', 'gone', 'open', 'pending'],
      in_progress: { pending: { repo_id: 'example', number: 8 } },
    },
  };
  const state = reviewState(detail);
  assert.deepEqual(state.counts, { pending: 1, dismissed: 2 });
  assert.deepEqual([...state.falsePositives], ['flagged']);
  assert.equal(state.flaggedCount, 1);
  assert.equal(reviewState({ ...detail, findings: [...detail.findings, detail.findings[0]] }).flaggedCount, 2);
  assert.equal(reviewRows(detail.findings, 'all', state), detail.findings);
  assert.deepEqual(reviewRows(detail.findings, 'false_positive', state).map(f => f.fingerprint), ['flagged']);
  assert.deepEqual(reviewRows(detail.findings, 'in_progress', state).map(f => f.fingerprint), ['pending']);
  assert.deepEqual(reviewRows(detail.findings, 'not_relevant', state).map(f => f.fingerprint), ['flagged', 'ordinary']);
  assert.equal(reviewState({ ...detail, findings: detail.findings.slice(1) }).falsePositives.size, 0);
  delete detail.annotations.false_positives;
  assert.equal(reviewState(detail).falsePositives.size, 0);
});

test('history compares complete reports with the same roots and engines regardless of ordering', () => {
  const first = report();
  const same = report({ id: 'other', engines: [...first.engines].reverse(), scanned_roots: ['/repo-b', '/repo-a', '/repo-b'] });
  const scans = [
    same, report({ truncated: true }), report({ skipped: [{ engine: 'a', reason: marker, failed: false }] }),
    report({ status: 'failed' }), report({ engines: [first.engines[0]] }), report({ scanned_roots: ['/repo-a'] }), first,
  ];
  assert.deepEqual(reportSeries(scans, first), [same, first]);
  assert.deepEqual(reportSeries(scans, scans[1]), []);
  assert.deepEqual(reportSeries(scans, undefined), []);
});

test('draft includes constrained references and incomplete coverage but omits free text, paths and trace data', () => {
  const draft = remediationDraft(finding({
    reachability: { state: 'called', steps: [{ path: marker, symbol: marker }], truncated: true },
    cve_ids: [marker, id],
  }), report({ skipped: [{ engine: marker, reason: marker, failed: true }] }));
  assert.equal(draft.title, 'Review ' + id);
  assert.ok(draft.description.includes(fingerprint));
  assert.match(draft.description, /scan-1.*2099-02-03/);
  assert.match(draft.description, /Symbol called \(partial trace\)/);
  assert.match(draft.description, /coverage was incomplete/);
  assert.match(draft.description, /v2\.4\.1/);
  assert.ok(!JSON.stringify(draft).includes(marker));
});

test('draft for a secret omits identifiers and versions from unrelated metadata', () => {
  const draft = remediationDraft(finding({ check: 'secret', fingerprint: marker }),
    report({ id: '/' + marker, created_at: marker }));
  assert.equal(draft.title, 'Review Secret handling finding');
  for (const text of [marker, id, 'v2.4.1', 'Invalid Date', 'Reachability']) {
    assert.ok(!JSON.stringify(draft).includes(text));
  }
});

test('draft falls back safely on malformed report metadata', () => {
  const row = finding({
    severity: marker, reachability: { state: marker }, cve_ids: {}, fixed_version: 'v1.0 ' + marker,
  } as unknown as SecurityFinding);
  const draft = remediationDraft(row, report());
  assert.doesNotMatch(JSON.stringify(draft), /private-test-value|undefined/);
  assert.match(draft.description, /unknown/i);
  assert.match(draft.description, /No call evidence/i);
});

test('single suppression uses a fresh unchecked option, requires a reason, and keeps restore separate', async () => {
  const { confirmer } = loadSource(new URL('../src/lib/confirm.svelte.ts', import.meta.url), {});
  const { promptSuppression } = loadSource(new URL('../src/modules/ide/security/bulkReview.ts', import.meta.url), {
    '../../../lib/confirm.svelte': { confirmer }, '../../../lib/toast.svelte': {},
  }, { TextEncoder });
  const sent: SecurityManageAction[] = [];
  const suppressions: Record<string, string> = {};
  const inProgress: Record<string, { repo_id: string; number: number }> = {};
  const page = componentFunctions(new URL('../src/modules/ide/security/IdeSecurityPage.svelte', import.meta.url), ['suppress'], {
    detail: { scan: report() }, selected: 'scan-1', alive: true, suppressions, inProgress, falsePositives: new Set(), promptSuppression,
    action: (run: () => Promise<void>) => run(), refresh: async () => {},
    manage: async (command: SecurityManageAction) => { sent.push(structuredClone(command)); },
  });
  const row = finding();
  for (const checked of [true, false]) {
    const pending = page.suppress(row);
    assert.equal(confirmer.checkboxLabel, 'Mark as a false positive');
    assert.equal(confirmer.checkboxChecked, false);
    confirmer.checkboxChecked = checked;
    confirmer.inputValue = 'é'.repeat(401);
    confirmer.submit();
    assert.ok(confirmer.inputError);
    assert.equal(confirmer.open, true);
    confirmer.inputValue = ' Reviewed ';
    confirmer.submit();
    await pending;
    assert.deepEqual(sent.pop(), {
      action: 'review_finding', scan_id: 'scan-1', fingerprint,
      decision: { state: 'not_relevant', reason: 'Reviewed', ...(checked ? { false_positive: true } : {}) },
    });
  }
  const cancelled = page.suppress(row);
  confirmer.checkboxChecked = true;
  confirmer.dismiss();
  await cancelled;
  assert.equal(sent.length, 0);
  suppressions[fingerprint] = 'Reviewed';
  await page.suppress(row);
  assert.deepEqual(sent, [{ action: 'review_finding', scan_id: 'scan-1', fingerprint, previous: { state: 'not_relevant', reason: 'Reviewed', false_positive: false }, decision: { state: 'reopen' } }]);
  inProgress[fingerprint] = { repo_id: 'repo-1', number: 11 };
  await page.suppress(row);
  assert.deepEqual(sent[1], {
    action: 'review_finding', scan_id: 'scan-1', fingerprint,
    previous: { state: 'in_progress', repo_id: 'repo-1', number: 11 }, decision: { state: 'reopen' },
  });
});

async function reviewBatch(outcome: 'cancel' | 'changed-before' | 'changed-in-queue' | 'changed-after' | 'success' | 'flagged'
  | 'missing-before' | 'hidden-in-prompt' | 'pruned-in-prompt' | 'reviewed-in-queue' | 'added-after') {
  const selected = new Set(['done', 'pending', 'a', 'b']);
  const matching = new Set(['a', 'b']);
  if (outcome === 'missing-before') matching.delete('b');
  const sent: SecurityManageAction[] = [];
  const events: string[] = [];
  let current = true;
  const { bulkReview } = loadSource(new URL('../src/modules/ide/security/bulkReview.ts', import.meta.url), {
    '../../../lib/confirm.svelte': { confirmer: {
      promptText: (message: string, opts: { validate: (text: string) => string | null; checkbox: { label: string; checked: boolean } }) => {
        assert.notEqual(outcome, 'missing-before');
        assert.match(message, /1 selected outside.*2 findings.*Example/);
        assert.equal(opts.checkbox.label, 'Mark all as false positives');
        assert.equal(opts.checkbox.checked, false);
        opts.checkbox.checked = outcome === 'flagged' || outcome === 'cancel';
        assert.ok(opts.validate('  '));
        assert.equal(opts.validate('é'.repeat(400)), null);
        assert.ok(opts.validate('é'.repeat(401)));
        current = outcome !== 'changed-before';
        if (outcome === 'hidden-in-prompt') matching.delete('b');
        if (outcome === 'pruned-in-prompt') selected.delete('b');
        return outcome === 'cancel' ? null : 'Reviewed';
      },
    } },
    '../../../lib/toast.svelte': { toasts: { success: () => events.push('success'), warn: () => events.push('warn') } },
  }, { TextEncoder });
  await bulkReview({
    selectedFingerprints: selected, hiddenCount: 1, projectName: 'Example', reportId: 'one',
    matchingIds: () => matching,
    suppressions: { done: 'accepted', pending: 'PR #42' },
    stillCurrent: () => current,
    action: (run: () => Promise<void>) => {
      if (outcome === 'changed-in-queue') current = false;
      if (outcome === 'reviewed-in-queue') matching.delete('b');
      return run();
    },
    manage: async (command: SecurityManageAction) => {
      sent.push(structuredClone(command));
      if (outcome === 'added-after') selected.add('new');
      if (outcome === 'changed-after') {
        current = false;
        selected.clear();
        selected.add('new');
      }
    },
    refresh: async () => { events.push('refresh'); },
  });
  return { sent, selected: [...selected], events };
}

test('bulk review confirms only actionable targets and validates reason bytes before refreshing', async () => {
  assert.deepEqual(await reviewBatch('success'), {
    sent: [{ action: 'dismiss_findings', scan_id: 'one', fingerprints: ['a', 'b'], reason: 'Reviewed' }],
    selected: [], events: ['refresh', 'success'],
  });
  assert.deepEqual((await reviewBatch('flagged')).sent, [
    { action: 'dismiss_findings', scan_id: 'one', fingerprints: ['a', 'b'], reason: 'Reviewed', false_positive: true },
  ]);
});

test('bulk review stops on cancellation or report change, and late success leaves the new report alone', async () => {
  for (const state of ['cancel', 'changed-before', 'changed-in-queue'] as const) {
    assert.deepEqual(await reviewBatch(state), { sent: [], selected: ['done', 'pending', 'a', 'b'], events: [] });
  }
  const stale = await reviewBatch('changed-after');
  assert.equal(stale.sent.length, 1);
  assert.deepEqual(stale.selected, ['new']);
  assert.deepEqual(stale.events, []);
});

test('bulk review stops the entire batch when a target disappears, becomes hidden, is deselected or reviewed', async () => {
  for (const state of ['missing-before', 'hidden-in-prompt', 'pruned-in-prompt', 'reviewed-in-queue'] as const) {
    assert.deepEqual(await reviewBatch(state), { sent: [], selected: ['a'], events: ['warn'] }, state);
  }
  const added = await reviewBatch('added-after');
  assert.deepEqual(added.selected, ['new']);
  assert.equal(added.sent.length, 1);
});

test('selection tracks every matching page but drops reviewed, removed and filtered findings on refresh', () => {
  const { pruneSelection } = loadSource(new URL('../src/modules/ide/security/bulkReview.ts', import.meta.url), {
    '../../../lib/confirm.svelte': {}, '../../../lib/toast.svelte': {},
  });
  const groups = Array.from({ length: 101 }, (_, i) => ({ findings: [finding({ fingerprint: String(i) })] }));
  const selected = selectableIds(groups, {});
  const refreshed = groups.filter((_, i) => i !== 2 && i !== 3);
  pruneSelection(selected, selectableIds(refreshed, { '1': 'PR #11' }));
  assert.equal(selected.size, 98);
  assert.equal(selected.has('100'), true);
  assert.equal(selected.has('1') || selected.has('2') || selected.has('3'), false);
});

test('location and package matches identify the limits of saved evidence', () => {
  assert.equal(matchEvidence(finding({ check: 'sast' })).label, 'Source location');
  assert.equal(matchEvidence(finding({ check: 'sast', line: null })).label, 'File match');
  assert.equal(matchEvidence(finding({ check: 'sast', path: '', line: null })).label, 'Rule match');
  assert.equal(matchEvidence(finding()).label, 'Package and version');
  assert.equal(matchEvidence(finding({ installed_version: null })).label, 'Package match');
  assert.equal(matchEvidence(finding({ package_name: null })).label, 'Advisory match');
});

test('missing Go checksum is a scoped coverage gap, independent of severity or other engines', () => {
  const missing = { engine: 'govulncheck', failed: true, reason: 'govulncheck failed on demo: missing go.sum entry for module providing package example.org/abc (imported by' };
  assert.equal(goCoverageGap(missing)?.title, 'Go coverage incomplete · demo');
  assert.match(goCoverageGap(missing)!.detail, /example.org\/abc/);
  assert.equal(goCoverageGap({ ...missing, engine: 'another' }), null);
  assert.equal(goCoverageGap({ ...missing, failed: false }), null);
  assert.equal(goCoverageGap({ ...missing, reason: 'timeout' }), null);
  const other = missing.reason.replace('example.org/abc', 'example.org/xyz');
  const multiple = goCoverageGap({ ...missing, reason: [missing.reason, other, other].join('\n') });
  assert.match(multiple!.detail, /2 packages, including example.org\/abc/);
  assert.match(multiple!.detail, /file can exist/);
  const absent = goCoverageGap({ ...missing, reason: 'open /temporary fixture/go.sum: no such file or directory' });
  assert.match(absent!.detail, /could not find the go.sum file/);
  assert.doesNotMatch(absent!.detail, /temporary fixture|entry for/);
  assert.equal(goCoverageGap({ ...missing, reason: 'open /tmp/go.sum: permission denied' }), null);
  assert.equal(goCoverageGap({ ...missing, reason: 'open /tmp/go.mod: no such file or directory' }), null);
});

test('the module-only explanation applies to Go manifests without a reported call path', () => {
  const row = finding({ path: 'sub/go.mod', reachability: { state: 'dependency_only', steps: [], truncated: false } });
  assert.equal(moduleOnly(row), true);
  assert.equal(moduleOnly({ ...row, path: 'go.mod' }), true);
  assert.equal(moduleOnly({ ...row, path: 'othergo.mod' }), false);
  assert.equal(moduleOnly({ ...row, path: 'package-lock.json' }), false);
  assert.equal(moduleOnly({ ...row, reachability: null }), false);
  assert.equal(moduleOnly({ ...row, reachability: { state: 'called', steps: [], truncated: false } }), false);
});
