// Pass 4 Browser major tasks unit tests:
// - OT-23.01: Verifiable source provenance, immutable attribution & drift diffing
// - OT-23.02: Workspace & identity containment for browser state & assistant context
// - OT-23.03: Research-session crash recovery without resubmitting forms

import { test, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import {
  buildExcerptProvenance,
  compareExcerptAgainstPage,
  formatHandoffExcerptWithProvenance,
  formatProvenanceAttribution,
  loadImmutableProvenance,
  readAnnotationProvenance,
  readPageProvenance,
  removeImmutableProvenance,
  saveImmutableProvenance,
} from '../src/modules/browser/provenance.ts';
import {
  assertDraftPayloadInScope,
  didIdentityScopeChange,
  filterScopedAnnotations,
  identityScopeKey,
  isTargetInScope,
} from '../src/modules/browser/identityScope.ts';
import {
  acknowledgeRecoveredTab,
  clearRecoveryScope,
  isSafeRestoreUrl,
  loadCrashedRecoveryPlan,
  makeFallbackCrashSnapshot,
  planSessionRecovery,
  redactActionTarget,
  upsertRecoverySnapshot,
  type TabRecoverySnapshot,
} from '../src/modules/browser/recovery.ts';
import { extractRecoverySnapshot, parseServer } from '../src/modules/browser/live/protocol.ts';
import type { BrowserAnnotation, BrowserPage } from '../src/lib/api/types.ts';

// Minimal in-memory localStorage mock for Node unit tests.
const memStore = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true,
  value: {
    getItem: (k: string) => (memStore.has(k) ? memStore.get(k)! : null),
    setItem: (k: string, v: string) => {
      memStore.set(k, String(v));
    },
    removeItem: (k: string) => {
      memStore.delete(k);
    },
    clear: () => {
      memStore.clear();
    },
  },
});

beforeEach(() => {
  memStore.clear();
});

// ── OT-23.01: Verifiable sources, dated excerpt diff, and handoff attribution ──

test('OT-23.01: save quoted paragraph, change page, retrieve dated excerpt with visible diff and attribution', () => {
  const pageV1Text =
    'Service Terms\n\nEnterprise accounts receive a 99.95% monthly uptime guarantee.\n\nBilling credits apply automatically.';
  const pageV1: BrowserPage & { fetched_at: string; content_sha256: string } = {
    url: 'https://vendor.example/terms',
    title: 'Vendor Terms',
    markdown: pageV1Text,
    html: '',
    engine: 'lightpanda',
    degraded: false,
    fetched_at: '2026-12-20T09:00:00Z',
    content_sha256: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
  };
  const pageProv = readPageProvenance(pageV1)!;
  assert.equal(pageProv.fetched_at, '2026-12-20T09:00:00Z');
  assert.equal(pageProv.content_sha256, pageV1.content_sha256);

  const saved = buildExcerptProvenance({
    url: pageV1.url,
    title: pageV1.title,
    fetchedAt: pageProv.fetched_at,
    contentSha256: pageProv.content_sha256,
    selector: 'article > p:nth-of-type(2)',
    exactText: 'Enterprise accounts receive a 99.95% monthly uptime guarantee.',
    pageText: pageV1Text,
  });
  saveImmutableProvenance('ws-1', 'ann-sla', saved);

  // Unchanged page -> verified.
  const verified = compareExcerptAgainstPage(saved, pageV1Text, '2026-12-20T10:00:00Z', {
    currentContentSha256: pageV1.content_sha256,
  });
  assert.equal(verified.status, 'verified');
  assert.deepEqual(verified.diff_lines, []);

  // Page edited elsewhere -> page_changed_quote_intact.
  const pageV1FooterEdit = `${pageV1Text}\n\nCopyright 2026.`;
  const intact = compareExcerptAgainstPage(saved, pageV1FooterEdit, '2026-12-20T10:30:00Z', {
    currentContentSha256: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
  });
  assert.equal(intact.status, 'page_changed_quote_intact');
  assert.notEqual(intact.saved_content_sha256, intact.current_content_sha256);

  // Quoted paragraph edited -> excerpt_changed with visible diff lines & dated attribution.
  const pageV2Text =
    'Service Terms\n\nEnterprise accounts receive a 99.90% monthly uptime guarantee.\n\nBilling credits apply automatically.';
  const changed = compareExcerptAgainstPage(saved, pageV2Text, '2026-12-20T12:00:00Z', {
    currentContentSha256: 'cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc',
  });
  assert.equal(changed.status, 'excerpt_changed');
  assert.equal(changed.saved_fetched_at, '2026-12-20T09:00:00Z');
  assert.equal(changed.current_fetched_at, '2026-12-20T12:00:00Z');
  assert.equal(changed.url, 'https://vendor.example/terms');
  assert.equal(changed.title, 'Vendor Terms');
  assert.equal(changed.selector, 'article > p:nth-of-type(2)');
  assert.deepEqual(changed.diff_lines, [
    '- Enterprise accounts receive a 99.95% monthly uptime guarantee.',
    '+ Enterprise accounts receive a 99.90% monthly uptime guarantee.',
  ]);

  // Attribution & handoff formatting preserve immutable URL, date, hash, and selector.
  const attr = formatProvenanceAttribution(saved);
  assert.match(attr, /Vendor Terms/);
  assert.match(attr, /https:\/\/vendor\.example\/terms/);
  assert.match(attr, /2026-12-20T09:00:00Z/);
  const handoff = formatHandoffExcerptWithProvenance(saved.quote_anchor!.exact, saved);
  assert.match(handoff, /\[Source: https:\/\/vendor\.example\/terms \| Title: Vendor Terms \| Fetched: 2026-12-20T09:00:00Z \| SHA-256: a{64} \| Selector: article > p:nth-of-type\(2\)\]/);
  assert.ok(handoff.includes('99.95% monthly uptime guarantee.'));
});

test('OT-23.01: saved provenance is immutable per annotation and isolated per workspace', () => {
  const first = buildExcerptProvenance({
    url: 'https://docs.example/v1',
    title: 'Docs v1',
    fetchedAt: '2026-12-20T08:00:00Z',
    contentSha256: '1111111111111111',
    selector: '#p1',
    exactText: 'Original claim',
  });
  const attemptOverwrite = buildExcerptProvenance({
    url: 'https://docs.example/v1',
    title: 'Docs v2',
    fetchedAt: '2026-12-20T12:00:00Z',
    contentSha256: '2222222222222222',
    selector: '#p1',
    exactText: 'Mutated claim',
  });
  saveImmutableProvenance('ws-a', 'ann-1', first);
  const kept = saveImmutableProvenance('ws-a', 'ann-1', attemptOverwrite);
  assert.equal(kept.fetched_at, '2026-12-20T08:00:00Z');
  assert.equal(kept.content_sha256, '1111111111111111');
  assert.equal(loadImmutableProvenance('ws-b', 'ann-1'), null);

  const ann: BrowserAnnotation = {
    id: 'ann-1',
    workspace_id: 'ws-a',
    tab_id: null,
    url: 'https://docs.example/v1',
    selector: '#p1',
    excerpt: '<p>Original claim</p>',
    text: 'Original claim',
    comment: '',
    color: 'yellow',
    created_at: '2026-12-20T08:00:00Z',
  };
  assert.equal(readAnnotationProvenance(ann).content_sha256, '1111111111111111');
  removeImmutableProvenance('ws-a', 'ann-1');
  assert.equal(loadImmutableProvenance('ws-a', 'ann-1'), null);
});

// ── OT-23.02: Workspace & identity containment ───────────────────────────────

test('OT-23.02: identityScopeKey, scope-change detection, and assistant context isolation', () => {
  const kA1 = identityScopeKey('ws-1', 'alice');
  const kB1 = identityScopeKey('ws-1', 'bob');
  const kA2 = identityScopeKey('ws-2', 'alice');
  assert.notEqual(kA1, kB1);
  assert.notEqual(kA1, kA2);
  assert.notEqual(kB1, kA2);

  assert.equal(
    didIdentityScopeChange({ workspaceId: 'ws-1', userId: 'alice' }, { workspaceId: 'ws-1', userId: 'alice' }),
    false,
  );
  assert.equal(
    didIdentityScopeChange({ workspaceId: 'ws-1', userId: 'alice' }, { workspaceId: 'ws-1', userId: 'bob' }),
    true,
  );
  assert.equal(
    didIdentityScopeChange({ workspaceId: 'ws-1', userId: 'alice' }, { workspaceId: 'ws-2', userId: 'alice' }),
    true,
  );

  const anns: BrowserAnnotation[] = [
    {
      id: 'm-ws1',
      workspace_id: 'ws-1',
      tab_id: null,
      url: 'https://same.example/app',
      selector: '#a',
      excerpt: 'ws1 data',
      text: 'ws1 data',
      comment: '',
      color: 'yellow',
      created_at: '2026-12-20T09:00:00Z',
    },
    {
      id: 'm-ws2',
      workspace_id: 'ws-2',
      tab_id: null,
      url: 'https://same.example/app',
      selector: '#b',
      excerpt: 'ws2 data',
      text: 'ws2 data',
      comment: '',
      color: 'yellow',
      created_at: '2026-12-20T09:00:00Z',
    },
  ];
  assert.deepEqual(
    filterScopedAnnotations(anns, 'ws-1', 'https://same.example/app').map((a) => a.id),
    ['m-ws1'],
  );
  assert.deepEqual(
    filterScopedAnnotations(anns, 'ws-2', 'https://same.example/app').map((a) => a.id),
    ['m-ws2'],
  );

  assert.equal(isTargetInScope({ threadId: 't1', title: 'T1', workspaceId: 'ws-1' }, 'ws-1'), true);
  assert.equal(isTargetInScope({ threadId: 't1', title: 'T1', workspaceId: 'ws-1' }, 'ws-2'), false);
  assert.equal(
    assertDraftPayloadInScope(
      { targetThreadId: 't1', targetWorkspaceId: 'ws-1', url: 'https://same.example', question: 'hi' },
      'ws-2',
    ),
    false,
  );
});

// ── OT-23.03: Research-session crash recovery without resubmitting forms ─────

test('OT-23.03: crash with 3 marked tabs and 1 pending form restores safe locations and marks without resubmitting', () => {
  const snaps: TabRecoverySnapshot[] = [
    {
      tab_id: 'tab-1',
      workspace_id: 'ws-1',
      owner_id: 'alice',
      safe_url: 'https://docs.example/spec',
      title: 'Spec',
      method: 'GET',
      scroll: { x: 0, y: 300 },
      annotation_ids: ['m1', 'm2'],
      safety: 'safe_read_only',
      pending_form: null,
      crashed: true,
      updated_at: '2026-12-20T12:00:00Z',
    },
    {
      tab_id: 'tab-2',
      workspace_id: 'ws-1',
      owner_id: 'alice',
      safe_url: 'https://rfc.example/1234',
      title: 'RFC 1234',
      method: 'GET',
      scroll: { x: 0, y: 800 },
      annotation_ids: ['m3'],
      safety: 'safe_read_only',
      pending_form: null,
      crashed: true,
      updated_at: '2026-12-20T12:01:00Z',
    },
    {
      tab_id: 'tab-3',
      workspace_id: 'ws-1',
      owner_id: 'alice',
      safe_url: 'https://portal.example/checkout',
      title: 'Checkout Form',
      method: 'GET',
      scroll: { x: 0, y: 120 },
      annotation_ids: ['m4'],
      safety: 'pending_form_submission',
      pending_form: {
        form_page_url: 'https://portal.example/checkout',
        action_target: 'https://user:secret@portal.example/api/orders?csrf=tok#confirm',
        method: 'post',
        dirty_field_count: 5,
        recorded_at: '2026-12-20T12:02:00Z',
      },
      crashed: true,
      updated_at: '2026-12-20T12:02:00Z',
    },
  ];
  for (const s of snaps) upsertRecoverySnapshot(s);

  const plan = loadCrashedRecoveryPlan('ws-1', 'alice');
  assert.equal(plan.tabs.length, 3);
  assert.equal(plan.safe_restorable_count, 3);
  assert.equal(plan.blocked_form_count, 1);
  assert.equal(plan.preserved_annotation_count, 4);

  const t1 = plan.tabs.find((t) => t.tab_id === 'tab-1')!;
  assert.equal(t1.action, 'restore_safe_get');
  assert.equal(t1.resubmit_blocked, false);
  assert.deepEqual(t1.annotation_ids, ['m1', 'm2']);

  const t3 = plan.tabs.find((t) => t.tab_id === 'tab-3')!;
  assert.equal(t3.action, 'restore_safe_hold_form');
  assert.equal(t3.restore_url, 'https://portal.example/checkout');
  assert.equal(t3.resubmit_blocked, true);
  assert.deepEqual(t3.annotation_ids, ['m4']);
  assert.equal(t3.pending_form?.method, 'POST');
  assert.equal(t3.pending_form?.action_target, 'https://portal.example/api/orders');
  assert.ok(!t3.pending_form?.action_target.includes('secret'));
  assert.ok(!t3.pending_form?.action_target.includes('tok'));

  // Scope isolation: another user or workspace sees zero crashed tabs.
  assert.equal(loadCrashedRecoveryPlan('ws-1', 'bob').tabs.length, 0);
  assert.equal(loadCrashedRecoveryPlan('ws-2', 'alice').tabs.length, 0);

  // Acknowledge one tab & clear the rest.
  acknowledgeRecoveredTab('ws-1', 'alice', 'tab-1');
  assert.equal(loadCrashedRecoveryPlan('ws-1', 'alice').tabs.length, 2);
  clearRecoveryScope('ws-1', 'alice');
  assert.equal(loadCrashedRecoveryPlan('ws-1', 'alice').tabs.length, 0);
});

test('OT-23.03: protocol recovery_available frame parsing and unsafe URL rejection', () => {
  assert.equal(isSafeRestoreUrl('https://example.com/a'), true);
  assert.equal(isSafeRestoreUrl('javascript:alert(1)'), false);
  assert.equal(isSafeRestoreUrl('about:blank'), false);
  assert.equal(isSafeRestoreUrl('file:///etc/passwd'), false);
  assert.equal(redactActionTarget('https://u:p@a.example/sub?k=v#h'), 'https://a.example/sub');

  const raw = JSON.stringify({
    type: 'recovery_available',
    snapshot: makeFallbackCrashSnapshot({
      tabId: 'tab-js',
      workspaceId: 'ws-1',
      ownerId: 'alice',
      url: 'javascript:alert(1)',
      title: 'Unsafe',
    }),
  });
  const parsed = parseServer(raw);
  assert.ok(parsed);
  const snap = extractRecoverySnapshot(parsed);
  assert.ok(snap);
  const plan = planSessionRecovery('ws-1', 'alice', [snap]);
  assert.equal(plan.tabs.length, 1);
  assert.equal(plan.tabs[0].action, 'skip_unsafe_url');
  assert.equal(plan.tabs[0].restore_url, null);
});
