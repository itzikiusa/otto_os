import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { SecurityFinding } from '../src/lib/api/types/ide-security.ts';
import { filterFindings, groupFindings } from '../src/modules/ide/security/securityViewModel.ts';
import { reviewRows, reviewState, selectableIds } from '../src/modules/ide/security/securityReportActions.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const source = (file: string) => new URL('../src/modules/ide/security/' + file, import.meta.url);
function fixture() {
  const storage = new Map<string, string>();
  const imports = {
    '../../../lib/storage': {
      lsGet: (key: string) => storage.get(key) ?? null,
      lsSet: (key: string, value: string) => storage.set(key, value),
      lsRemove: (key: string) => storage.delete(key),
    },
  };
  const { SeverityVisibility } = loadSource(source('severityVisibility.svelte.ts'), imports, {}, { relative: true });
  const rules = loadSource(source('reviewRules.ts'), imports, {}, { relative: true });
  const rule = { ...rules.newReviewRule(), name: 'Check confidence', relevanceFilter: 'low_confidence' };
  const versions = loadSource(source('reviewViewVersions.ts'), imports, {}, { relative: true });
  return { storage, rule, rules, versions, levels: new SeverityVisibility('one', 'all') };
}

function row(fingerprint: string, detail: Partial<SecurityFinding> = {}): SecurityFinding {
  return {
    fingerprint, engine: 'example', check: 'sast', severity: 'high', relevance: 'low_confidence',
    root: 'demo', path: 'example', line: null, rule: 'test', title: 'Example', description: '', fix: '',
    ...detail,
  };
}

test('rules persist only per project, and deleting the last rule clears the preference', () => {
  const { storage, rule, rules } = fixture();
  assert.equal(rules.readRules('one').length, 0);
  assert.equal(rules.writeRules('one', [rule]), true);
  assert.deepEqual(structuredClone(rules.readRules('one')), [rule]);
  assert.equal(rules.readRules('other').length, 0);
  const renamed = { ...rule, name: 'Prioritize', severity: 'high' };
  assert.equal(rules.writeRules('one', [renamed]), true);
  assert.deepEqual(structuredClone(rules.readRules('one')), [renamed]);
  assert.equal(rules.writeRules('one', []), true);
  assert.equal(storage.size, 0);
});

test('invalid and incompatible metadata never widens a saved review rule', () => {
  const { storage, rule, rules } = fixture();
  assert.ok(rules.ruleError(rules.newReviewRule()));
  assert.ok(rules.ruleError({ ...rule, checkFilter: 'secret', reachFilter: 'partial' }));
  assert.ok(rules.ruleError({ ...rule, checkFilter: 'sast', reachFilter: 'dependency_only' }));
  assert.equal(rules.writeRules('one', [{ ...rule, unsupported: 'extra condition' }]), false);
  assert.equal(storage.size, 0);
  assert.equal(rules.ruleError({ ...rule, checkFilter: 'vulnerability', reachFilter: 'dependency_only' }), '');
  assert.equal(rules.describeRule(rule), 'Low confidence');
  rules.writeRules('one', [rule]);
  const [key] = storage.keys();
  for (const invalid of ['bad', 'null', '{}']) {
    storage.set(key, invalid);
    assert.equal(rules.readRules('one').length, 0);
  }
  storage.set(key, JSON.stringify([
    null, {}, { ...rule, name: 'x', severity: 'future' }, { ...rule, name: 'y', reachFilter: 'invalid' },
    { ...rule, name: 'z', checkFilter: 'unsupported' }, { ...rule, name: 'extra', unsupported: 'condition' },
    rule, { ...rule, name: ' CHECK CONFIDENCE ' },
  ]));
  assert.deepEqual(structuredClone(rules.readRules('one')), [rule]);
});

test('low-confidence queue counts equal the selectable open report rows after severity exclusions and reviews', () => {
  const { rules, levels, rule } = fixture();
  const detail = {
    findings: [row('low', { severity: 'low' }), row('other', { relevance: 'applicable' }),
      row('suppressed'), row('pr'), row('match'), row('another')],
    annotations: { suppressions: { suppressed: 'decided' }, in_progress: { pr: { repo_id: 'repo', number: 42 } } },
  };
  levels.toggle('low', detail, new Set());
  const visible = levels.visible(detail);
  const reviews = reviewState(visible);
  const { suppressions } = reviews;
  const matches = filterFindings(visible.findings, suppressions, rules.ruleFilters(rule));
  const selectable = selectableIds(groupFindings(matches, 'issue'), suppressions);
  assert.deepEqual([...selectable].sort(), ['another', 'match']);
  assert.equal(rules.previewMatches(rule, visible.findings, reviews, []).shown, selectable.size);
  assert.equal(rules.previewMatches(rule, visible.findings, { ...reviews, suppressions: { ...suppressions, match: 'Reviewed' } }, []).shown, 1);
  assert.equal(detail.findings.length, 6);
});

test('a rule applies through the result filters, clearing prior search and reviewed state but preserving hidden levels', () => {
  const { rules, levels, rule } = fixture();
  levels.toggle('low', null, new Set());
  const state = componentFunctions(source('IdeSecurityPage.svelte'), ['resetViewFilters'], {
    levels, metadata: { producer: "old" }, showSuppressed: true, reviewFilter: 'false_positive', reachFilter: 'all', severity: 'low', relevanceFilter: 'actionable',
    engineFilter: 'one', repoFilter: 'two', search: 'text', debouncedSearch: 'text', checkFilter: 'secret',
    quick: { fixAvailableOnly: true, hasCveOnly: true, comparisonFilter: 'new' },
  });
  const view = { ...rule, severity: 'high', checkFilter: 'sast' };
  state.resetViewFilters(rules.ruleFilters(view));
  assert.equal(state.reviewFilter, 'all');
  assert.equal(state.metadata, undefined);
  assert.deepEqual(state.quick, { fixAvailableOnly: false, hasCveOnly: false, comparisonFilter: 'all' });
  const filters = { ...state, ...state.quick, severity: levels.priority };
  assert.equal(rules.isRuleActive(view, filters), true);
  assert.equal(rules.isRuleActive(view, { ...filters, showSuppressed: true }), false);
  state.resetViewFilters();
  assert.equal(state.relevanceFilter, 'actionable');
  assert.equal(levels.priority, 'all');
  assert.deepEqual([...levels.hidden], ['low']);
});

test('counts span all pages and use only saved metadata', () => {
  const { rules, rule } = fixture();
  const queue = { ...rule, checkFilter: 'vulnerability', reachFilter: 'dependency_only' };
  const rows = Array.from({ length: 10_000 }, (_, i) => {
    const item = row(String(i), { check: 'vulnerability', reachability: {
      state: i % 2 ? 'called' : 'dependency_only', steps: [], truncated: false,
    } });
    Object.defineProperty(item, 'description', { get() { throw new Error('Unexpected text read'); } });
    return item;
  });
  assert.equal(rules.previewMatches(queue, rows, { ...reviewState(null), suppressions: { '9000': 'PR #11' } }, []).shown, 4_999);
});

test('rule file round-trips only names and enumerated filters without writing on preview', () => {
  const { rules, rule, storage } = fixture();
  const file = rules.reviewRuleFile([{ ...rule, projectId: 'local project', search: 'private text', findings: [row('x')] }]);
  assert.deepEqual(structuredClone(file), { format: 'otto-review-rules', version: 1, rules: [rule] });
  const preview = rules.previewRuleImport(JSON.stringify(file), []);
  assert.deepEqual(structuredClone(preview.additions), [rule]);
  assert.equal(preview.hasConflicts, false);
  assert.equal(storage.size, 0);
});

test('invalid rule files reject all entries, including incompatible conditions and unknown fields', () => {
  const { rules, rule } = fixture();
  const file = rules.reviewRuleFile([rule]);
  for (const invalid of [
    'bad', 'null', '[]', '{}', JSON.stringify({ ...file, version: 3 }), JSON.stringify({ ...file, version: '1' }),
    JSON.stringify({ ...file, format: 'other' }), JSON.stringify({ ...file, project: 'extra' }),
    JSON.stringify({ ...file, rules: [] }), JSON.stringify({ ...file, rules: {} }),
  ]) assert.throws(() => rules.previewRuleImport(invalid, []));
  for (const entry of [
    null, {}, { ...rule, name: '  ' }, { ...rule, search: 'not allowed' }, { ...rule, severity: 'unsupported' },
    { ...rule, checkFilter: 'secret', reachFilter: 'partial' }, { ...rule, reachFilter: undefined },
  ]) {
    assert.throws(() => rules.previewRuleImport(JSON.stringify({ ...file, rules: [rule, entry] }), []), /View 2 is invalid/);
  }
});

test('preview skips existing names and duplicate rows and never chooses a winner between conflicting names', () => {
  const { rules, rule } = fixture();
  const stored = { ...rule, name: 'Existing' };
  const added = { ...rule, name: 'New' };
  const data = rules.reviewRuleFile([
    { ...stored, name: ' eXISTING ' }, { ...rule, severity: 'low' }, added, { ...added, name: 'NEW' },
    { ...rule, name: 'Second', severity: 'high' }, { ...rule, name: 'second', severity: 'critical' },
  ]);
  const preview = rules.previewRuleImport(JSON.stringify(data), [stored, rule]);
  assert.deepEqual(structuredClone(preview.additions), [added]);
  assert.deepEqual(structuredClone(preview.rows).map((r: { label: string }) => r.label),
    ['Already saved', 'Name conflict', 'New', 'Duplicate in file', 'Name conflict', 'Name conflict']);
  assert.equal(preview.hasConflicts, true);
  assert.equal(rules.previewRuleImport(JSON.stringify(data), [stored, rule, added]).additions.length, 0);
});

test('a second window changing local rules during preview prevents a stale import from replacing them', () => {
  const { rules, rule } = fixture();
  assert.equal(rules.writeRules('one', [rule]), true);
  const page = componentFunctions(source('SecurityReviewRules.svelte'), ['persist'], {
    projectId: 'one', rules: rules.readRules('one'), saveError: '',
    readRules: rules.readRules, writeRules: rules.writeRules, reviewRuleFile: rules.reviewRuleFile,
  });
  const imported = { ...rule, name: 'Import' };
  const separate = { ...rule, name: 'Other tab' };
  assert.equal(rules.writeRules('one', [rule, separate]), true);
  assert.equal(page.persist([rule, imported]), false);
  assert.match(page.saveError, /another window/);
  assert.deepEqual(structuredClone(rules.readRules('one')), [rule, separate]);
});

test('extended report conditions are explicit, portable and incompatible fields fail closed', () => {
  const { rules, rule, storage } = fixture();
  const metadata = { producer: 'Desk', repository: 'demo', context: 'test', packageName: '@demo/sample', identifier: 'ID-2' };
  const extended = { ...rule, metadata, reviewFilter: 'in_progress' };
  const file = rules.reviewRuleFile([rule, extended]);
  assert.equal(file.version, 2);
  assert.deepEqual(structuredClone(file.rules[1]), extended);
  const view = rules.previewRuleImport(JSON.stringify({ ...file, rules: [extended] }), []);
  assert.deepEqual(structuredClone(view.additions), [extended]);
  assert.equal(storage.size, 0);
  assert.equal(rules.writeRules('two', view.additions), true);
  assert.deepEqual(structuredClone(rules.readRules('two')), [extended]);
  assert.equal(rules.readRules('one').length, 0);
  assert.equal(rules.previewRuleImport(JSON.stringify(file), []).hasConflicts, true);
  assert.throws(() => rules.previewRuleImport(JSON.stringify({ ...file, version: 1 }), []), /version 2/);
  for (const bad of [
    { metadata: {} }, { metadata: null }, { metadata: { ...metadata, extra: 'field' } },
    { metadata: { identifier: ' ' } }, { metadata: { repository: '/tmp/demo' } },
    { metadata: { context: 'missing' } }, { metadata: { producer: ['Desk'] } },
    { metadata: { context: 'toString' } }, { reviewFilter: 'unknown' },
  ]) {
    assert.throws(() => rules.previewRuleImport(JSON.stringify({ ...file, rules: [{ ...extended, ...bad }] }), []), /invalid/);
  }
});

test('view preview reconciles every occurrence across independent conditions and review decisions', () => {
  const { rules, rule } = fixture();
  const metadata = { producer: 'Desk', repository: 'demo', context: 'test', packageName: 'sample', identifier: 'ID-2' };
  const sample = (id: string, changes: Partial<SecurityFinding> = {}) => row(id, {
    path: 'tests/demo.ts', engine: 'sarif', sarif_source: { name: 'Desk' },
    root: '/workspace/demo', package_name: 'sample', rule: 'ID-2', ...changes,
  });
  const rows = [sample('open'), sample('pending'), sample('dismissed'), sample('fp'),
    sample('hidden', { severity: 'low' }), sample('other', { path: 'src/example.ts' }),
    sample('different', { rule: 'ID-20' }), sample('missing', { package_name: null }),
    sample('empty', { sarif_source: null }), sample('another', { root: 'other' }),
    sample('helper', { path: 'test-support/sample.ts' }), sample('fixture', { path: 'fixtures/sample.ts' })];
  const state = reviewState({
    findings: rows, scan: {} as never, annotations: {
      existing: [], baseline: [], suppressions: { dismissed: 'reason', fp: 'reason', hidden: 'reason' },
      false_positives: ['fp'], in_progress: { pending: { repo_id: 'sample', number: 9 } },
    },
  });
  const open = { ...rule, metadata };
  const totals = rules.previewMatches(open, rows, state, ['low']);
  assert.deepEqual(structuredClone(totals), { shown: 3, hidden: 1, reviewed: 3, different: 3, missing: 2, otherStatus: 0 });
  assert.equal(rules.previewText(open, totals), '3 open of 12 · 1 hidden by severity · 3 already reviewed · 2 missing fields · 3 outside filters');
  const visible = rows.filter(item => item.severity !== 'low');
  for (const [reviewFilter, ids] of [
    ['in_progress', ['pending']], ['not_relevant', ['dismissed', 'fp']], ['false_positive', ['fp']],
  ] as const) {
    const saved = { ...open, reviewFilter };
    const filters = rules.ruleFilters(saved);
    const applied = filterFindings(reviewRows(visible, filters.reviewFilter, state), state.suppressions, filters);
    assert.deepEqual(applied.map(row => row.fingerprint), ids);
    assert.equal(rules.previewMatches(saved, rows, state, ['low']).shown, applied.length);
    assert.equal(rules.isRuleActive(saved, filters), true);
    assert.equal(rules.isRuleActive(saved, { ...filters, metadata: { ...metadata, repository: undefined } }), false);
    assert.equal(rules.isRuleActive(saved, { ...filters, reviewFilter: 'all' }), false);
  }
  for (const context of ['fixture', 'helper']) {
    const filter = rules.ruleFilters({ ...open, metadata: { ...metadata, context } });
    assert.deepEqual(filterFindings(rows, state.suppressions, filter).map(row => row.fingerprint), [context]);
  }
});

test('view snapshots are independent across projects and preserve the original portable conditions', () => {
  const { storage, rule, versions } = fixture();
  const first = versions.snapshot('one', versions.readArchive('one'), [rule]);
  assert.equal(first.versions[0].number, 1);
  rule.name = 'Changed name';
  assert.equal(first.versions[0].file.rules[0].name, 'Check confidence');
  const second = versions.snapshot('one', first, [rule]);
  assert.equal(versions.matchingVersion(second, [rule]).number, 2);
  assert.equal(versions.snapshot('one', second, [rule]), null);
  assert.equal(versions.readArchive('two').versions.length, 0);
  assert.equal(versions.snapshot('two', versions.readArchive('two'), [rule]).versions[0].number, 1);
  const after = versions.forgetVersion('one', second, 2);
  assert.equal(after.versions.length, 1);
  assert.equal(versions.snapshot('one', after, [rule]).versions[0].number, 3);
  assert.equal(storage.size, 2);
});

test('restoring a saved view reproduces its preview without changing another project’s version', async () => {
  const { rules, rule, versions } = fixture();
  const sample = [row('one'), row('two'), row('three', { severity: 'medium' })];
  const preview = (project: string) => {
    const [view] = rules.readRules(project);
    const archive = versions.readArchive(project);
    return {
      version: versions.matchingVersion(archive, [view]).number,
      name: view.name,
      label: rules.describeRule(view),
      totals: rules.previewText(view, rules.previewMatches(view, sample, reviewState(null), [])),
    };
  };
  for (const project of ['first', 'second']) {
    const initial = [{ ...rule, name: 'Saved view', severity: 'medium' }];
    const archive = versions.snapshot(project, versions.readArchive(project), initial);
    const changed = [{ ...rule, name: 'Saved view', severity: 'high' }];
    assert.ok(versions.snapshot(project, archive, changed));
    assert.ok(rules.writeRules(project, initial));
  }
  const before = preview('first');
  const archive = versions.readArchive('first');
  const original = archive.versions.find((entry: { number: number }) => entry.number === 1);
  for (const project of ['first', 'second']) {
    assert.ok(rules.writeRules(project, versions.readArchive(project).versions[0].file.rules));
  }
  const other = preview('second');
  assert.equal(before.version, 1);
  assert.equal(other.version, 2);
  assert.deepEqual(preview('first'), other);
  assert.notEqual(before.totals, other.totals);
  const page = componentFunctions(source('SecurityReviewRules.svelte'), ['persist', 'restore'], {
    ...rules, rules: rules.readRules('first'), projectId: 'first', chosen: 'Saved view', saveError: '',
  });
  const dialog = componentFunctions(source('SavedViewVersions.svelte'), ['unchanged', 'replace'], {
    ...rules, projectId: 'first', rules: page.rules, archive, current: archive.versions[0],
    readArchive: versions.readArchive, viewing: original, alive: true, error: '',
    confirmer: { ask: async () => true }, restore: page.restore, onclose() {}, toasts: { success() {} },
  });
  await dialog.replace();
  assert.equal(dialog.error, '');
  assert.deepEqual(preview('first'), before);
  assert.deepEqual(preview('second'), other);
  assert.deepEqual(versions.readArchive('first'), archive);
});

test('a stale writer, a failed write or a damaged archive never replaces existing versions', () => {
  const { storage, rule, versions } = fixture();
  const initial = versions.readArchive('one');
  const saved = versions.snapshot('one', initial, [rule]);
  const changed = [{ ...rule, name: 'Changed name' }];
  assert.equal(versions.snapshot('one', initial, changed), null);
  assert.equal(versions.snapshot('one', saved, [{ ...rule, findings: ['not portable'] }]), null);
  assert.equal(versions.snapshot('one', saved, [rule, rule]), null);
  const [key, raw] = [...storage.entries()][0];
  storage.set = () => storage;
  assert.equal(versions.snapshot('one', saved, changed), null);
  assert.equal(versions.forgetVersion('one', saved, 1), null);
  assert.equal(storage.get(key), raw);
  Map.prototype.set.call(storage, key, raw.replace('"project":"one"', '"project":"other"'));
  assert.equal(versions.readArchive('one'), null);
  assert.equal(versions.snapshot('one', initial, changed), null);
  Map.prototype.set.call(storage, key, 'broken');
  assert.equal(versions.readArchive('one'), null);
});
