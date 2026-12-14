import { test } from 'node:test';
import assert from 'node:assert/strict';
import { ReportReturn, reportQuickFilters } from '../src/modules/ide/security/reportReturn.ts';
import type { SecurityScanSummary } from '../src/lib/api/types/ide-security.ts';
import { loadSource } from './sourceHarness.ts';

function header() {
  const node = {} as HTMLElement;
  let focused = false;
  const doc = { location: { hash: '#/ide/security' }, body: node, activeElement: node };
  return {
    ownerDocument: doc, hidden: false, inert: false, shell: {} as HTMLElement,
    getClientRects() { return this.hidden ? [] : [{}]; },
    closest(selector: string) { return selector === '#app-content' ? this.shell : this.inert ? {} : null; },
    focus(options: FocusOptions) { assert.equal(options.preventScroll, true); focused = true; },
    get focused() { return focused; },
  };
}

test('enter a plain report at its header without scrolling or changing selection', () => {
  const report = new ReportReturn('a', () => undefined);
  const button = header();
  report.focusEntry(button as unknown as HTMLButtonElement);
  assert.equal(button.focused, true);
  const webkit = header();
  webkit.ownerDocument.activeElement = webkit.shell;
  report.focusEntry(webkit as unknown as HTMLButtonElement);
  assert.equal(webkit.focused, true);
});

test('a hidden header, explicit destination, input or restore bookmark wins', () => {
  const scan = { id: 's', status: 'completed' } as SecurityScanSummary;
  const report = new ReportReturn('b', () => scan);
  for (const state of ['hidden', 'inert', 'route', 'input', 'return']) {
    const button = header();
    button.hidden = state === 'hidden';
    button.inert = state === 'inert';
    if (state === 'input') button.ownerDocument.activeElement = {} as HTMLElement;
    if (state === 'route') button.ownerDocument.location.hash += '/review/example';
    if (state === 'return') report.remember('local');
    new ReportReturn('b', () => scan).focusEntry(button as unknown as HTMLButtonElement);
    assert.equal(button.focused, false, state);
  }
});

test('phone handoff waits for the new chrome and yields to navigation or a user focus change', () => {
  const more = header();
  const toolbar = { isConnected: true, querySelector: () => more };
  const action = { matches: () => true, closest: () => toolbar };
  const doc = { activeElement: action as object, body: {} };
  let pending: (() => void) | undefined;
  const { focusCollapsedControl } = loadSource(new URL('../src/modules/ide/security/reportReturn.ts', import.meta.url), {}, {
    document: doc,
    requestAnimationFrame: (frame: () => void) => { pending = frame; return 1; },
    cancelAnimationFrame: () => { pending = undefined; },
  });
  focusCollapsedControl(false);
  assert.equal(pending, undefined);
  const cleanup = focusCollapsedControl(true);
  assert.equal(more.focused, false);
  cleanup();
  assert.equal(pending, undefined);
  for (const next of ['input', 'unmounted', 'body']) {
    doc.activeElement = action;
    focusCollapsedControl(true);
    doc.activeElement = next === 'input' ? {} : doc.body;
    toolbar.isConnected = next !== 'unmounted';
    (pending as (() => void) | undefined)?.();
    assert.equal(more.focused, next === 'body');
  }
});

test('a missing occurrence falls back once unless a person chose another control', () => {
  const report = { id: 'old', status: 'completed' } as SecurityScanSummary;
  for (const condition of ['missing', 'input', 'unmounted', 'replaced']) {
    new ReportReturn('review', () => report).remember('row');
    const button = header();
    const page = new ReportReturn('review', () => condition === 'replaced' ? { ...report, id: 'new' } : report);
    const entry = page.focusEntry(button as unknown as HTMLButtonElement);
    assert.equal(button.focused, false);
    if (condition === 'input') button.ownerDocument.activeElement = {} as HTMLElement;
    if (condition === 'unmounted') entry.destroy();
    assert.equal(page.restore(() => []), undefined);
    const expected = condition === 'missing' || condition === 'replaced';
    assert.equal(button.focused, expected, condition);
    button.ownerDocument.activeElement = button.ownerDocument.body;
    page.restore(() => assert.fail('a missed bookmark must be consumed'));
    assert.equal(button.focused, expected);
  }
});

test('report navigation restores quick filters once and drops them if the report disappeared', () => {
  const report = { id: 'selected', status: 'completed' } as SecurityScanSummary;
  const filters = { fixAvailableOnly: true, hasCveOnly: true, comparisonFilter: 'persisted' as const };
  const from = new ReportReturn('review', () => report, () => ({ ...filters }));
  const cancel = from.remember('row');
  cancel();
  assert.equal(new ReportReturn('review', () => report).filtersFor(report.id), undefined);
  from.remember('row');
  const back = new ReportReturn('review', () => report);
  const quick = reportQuickFilters(back, report.id);
  assert.deepEqual(quick.initial, filters);
  quick.change('replacement', quick.initial);
  assert.deepEqual(quick.initial, { fixAvailableOnly: false, hasCveOnly: false, comparisonFilter: 'all' });
  back.restore(() => []);
  assert.equal(back.filtersFor(report.id), undefined);
  from.remember('row');
  const same = new ReportReturn('review', () => report);
  const restored = reportQuickFilters(same, report.id);
  same.restore(() => []);
  restored.change('different', restored.initial);
  assert.deepEqual(restored.initial, { ...filters, comparisonFilter: 'all' });
  from.remember('row');
  assert.equal(new ReportReturn('other', () => report).filtersFor(report.id), undefined);
});
