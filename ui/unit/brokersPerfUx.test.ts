import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  base64ByteLength,
  cloneProduceDraft,
  formatHexDump,
  getProduceJsonState,
  isScopedProduceShortcut,
  mergeHydratedExportMessages,
  parseSelectedJson,
  produceDraftMatches,
  tailCoversSelection,
  truncatedExportCoords,
  validateConsumeInputs,
} from '../src/modules/brokers/topicDetailHelpers.ts';
import {
  applyGroupLagDeltas,
  computeTopicSubtotals,
  filterGroupList,
  validateResetInput,
} from '../src/modules/brokers/groupsUtil.ts';
import { connectionSettingsKey } from '../src/modules/brokers/clusterFormHelpers.ts';
import {
  collectCleanupOptions,
  filterAndSortTopics,
  topicPolicyOf,
} from '../src/modules/brokers/topicsUtil.ts';
import type { GroupSummary, KafkaMessage, TopicSummary } from '../src/lib/api/types';

test('isScopedProduceShortcut scopes Cmd/Ctrl+Enter to active Produce form and ignores repeat/composing/handled', () => {
  const base = {
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    key: 'Enter',
    defaultPrevented: false,
    repeat: false,
    isComposing: false,
    keyCode: 13,
  };
  assert.equal(isScopedProduceShortcut(base, true), true);
  assert.equal(isScopedProduceShortcut({ ...base, metaKey: false, ctrlKey: true }, true), true);
  assert.equal(isScopedProduceShortcut(base, false), false);
  assert.equal(isScopedProduceShortcut({ ...base, defaultPrevented: true }, true), false);
  assert.equal(isScopedProduceShortcut({ ...base, repeat: true }, true), false);
  assert.equal(isScopedProduceShortcut({ ...base, isComposing: true }, true), false);
  assert.equal(isScopedProduceShortcut({ ...base, keyCode: 229 }, true), false);
  assert.equal(isScopedProduceShortcut({ ...base, altKey: true }, true), false);
});

test('truncatedExportCoords and mergeHydratedExportMessages hydrate exact displayed coordinates in order', () => {
  const mk = (partition: number, offset: number, text: string, truncated = false): KafkaMessage => ({
    partition,
    offset,
    timestamp_ms: 1000 + offset,
    key: null,
    value: { format: 'json', text, truncated },
    headers: [],
    size_bytes: text.length,
  });
  const snapshot = [mk(0, 10, 'small', false), mk(1, 20, 'cut...', true), mk(0, 11, 'cut2...', true)];
  assert.deepEqual(truncatedExportCoords(snapshot), [
    { partition: 1, offset: 20 },
    { partition: 0, offset: 11 },
  ]);

  const hydrated = [mk(1, 20, '{"full":20}', false)];
  const merged = mergeHydratedExportMessages(snapshot, hydrated);
  assert.equal(merged.missingTruncated, 1);
  assert.equal(merged.messages[0].value?.text, 'small');
  assert.equal(merged.messages[1].value?.text, '{"full":20}');
  assert.equal(merged.messages[2].value?.text, 'cut2...');
});

test('produce confirmation excludes Base64 padding from the decoded value size', () => {
  for (const value of ['', 'YQ==', 'YWI=', 'YWJj', 'AAECAw==']) {
    assert.equal(base64ByteLength(value), atob(value).length, value);
  }
});

test('hex inspector counts source bytes when the daemon omits raw_base64 above 256 KiB', () => {
  const string = '😊'.repeat(65537);
  const size = new TextEncoder().encode(string).length;
  const base64 = btoa('\xf0\x9f\x98\x8a'.repeat(65537));
  const hex = 'f09f988a'.repeat(65537);
  for (const [format, text] of Object.entries({ string, base64, hex })) {
    const dump = formatHexDump({
      partition: 0, offset: 1, timestamp_ms: null, key: null, headers: [],
      value: { format, text }, size_bytes: size,
    });
    assert.ok(dump.startsWith('000000  f0 9f 98 8a'), format);
    assert.ok(dump.endsWith(`… (${size - 4096} more bytes truncated in hex view)`), format);
  }
});

test('produceDraftMatches prevents clearing next draft edited while send was in flight', () => {
  const submitted = cloneProduceDraft({
    keyMode: 'value',
    key: 'k1',
    keyBase64: false,
    valueMode: 'payload',
    value: '{"a":1}',
    valueBase64: false,
    partition: 0,
    headers: [{ key: 'h1', value: 'v1' }],
  });
  const identical = cloneProduceDraft(submitted);
  assert.equal(produceDraftMatches(submitted, identical), true);

  const editedValue = cloneProduceDraft({ ...submitted, value: '{"a":2}' });
  assert.equal(produceDraftMatches(submitted, editedValue), false);

  const editedHeader = cloneProduceDraft(submitted);
  editedHeader.headers[0].value = 'v2';
  assert.equal(produceDraftMatches(submitted, editedHeader), false);
});

test('tailCoversSelection detects partition switch stall when cursor is missing', () => {
  const onlyP0 = new Map([[0, 42]]);
  const parts = [{ id: 0 }, { id: 1 }];
  assert.equal(tailCoversSelection(0, onlyP0, 0, parts), true);
  assert.equal(tailCoversSelection(1, onlyP0, 0, parts), false);
  assert.equal(tailCoversSelection('', onlyP0, 0, parts), false);

  const allParts = new Map([
    [0, 42],
    [1, 9],
  ]);
  assert.equal(tailCoversSelection('', allParts, '', parts), true);
  assert.equal(tailCoversSelection(1, allParts, '', parts), true);
});

test('applyGroupLagDeltas merges lag updates and clears pending when job finishes', () => {
  const initial: GroupSummary[] = [
    { group_id: 'g1', state: 'Stable', protocol_type: 'consumer', members: 1, total_lag: null, lag_pending: true },
    { group_id: 'g2', state: 'Empty', protocol_type: 'consumer', members: 0, total_lag: null, lag_pending: true },
  ];
  const wave1 = applyGroupLagDeltas(initial, {
    generation: 1,
    seq: 5,
    lag_pending: true,
    deltas: [{ group_id: 'g1', total_lag: 12, lag_pending: false }],
  });
  assert.equal(wave1[0].total_lag, 12);
  assert.equal(wave1[0].lag_pending, false);
  assert.equal(wave1[1].lag_pending, true);

  const wave2 = applyGroupLagDeltas(wave1, {
    generation: 1,
    seq: 6,
    lag_pending: false,
    deltas: [],
  });
  assert.equal(wave2[1].lag_pending, false);
});

test('connectionSettingsKey detects connection draft divergence and ignores unused protocol fields', () => {
  const base = {
    bootstrap: 'b1:9092',
    security: 'plaintext' as const,
    mechanism: 'plain' as const,
    saslUser: 'ignored',
    saslPass: '',
    tlsSkip: false,
    srUrl: '',
    srUser: 'ignored',
    srPass: '',
    metricsUrl: '',
    tunnelOpen: false,
    tunHost: 'ignored',
    tunPort: '22',
    tunUser: '',
    tunIdentity: '',
  };
  assert.equal(
    connectionSettingsKey(base),
    connectionSettingsKey({ ...base, saslUser: 'other', tunHost: 'bastion' }),
  );
  assert.notEqual(
    connectionSettingsKey(base),
    connectionSettingsKey({ ...base, bootstrap: 'b2:9092' }),
  );
  assert.notEqual(
    connectionSettingsKey(base),
    connectionSettingsKey({ ...base, srUrl: 'http://sr:8081' }),
  );
});

test('filterAndSortTopics matches unvisited-page topics using policies map', () => {
  const topics: TopicSummary[] = [
    { name: 'a-delete', partitions: 1, replication_factor: 1, message_count: -1, cleanup_policy: null, internal: false },
    { name: 'z-compact', partitions: 1, replication_factor: 1, message_count: -1, cleanup_policy: null, internal: false },
  ];
  const policies = { 'a-delete': 'delete', 'z-compact': 'compact' };
  const stats = {};
  assert.equal(topicPolicyOf('z-compact', policies, stats), 'compact');
  assert.deepEqual(collectCleanupOptions(policies, stats), ['compact', 'delete']);
  const filtered = filterAndSortTopics({
    baseTopics: topics,
    cleanupFilter: 'compact',
    policies,
    stats,
    sortCol: 'name',
    sortDir: 'asc',
  });
  assert.deepEqual(
    filtered.map((t) => t.name),
    ['z-compact'],
  );
});

test('extracted validation and view helpers preserve exact semantics', () => {
  assert.equal(validateConsumeInputs(50, 'latest', 0, ''), '');
  assert.ok(validateConsumeInputs(0, 'latest', 0, ''));
  assert.ok(validateConsumeInputs(50, 'offset', -1, ''));
  assert.equal(getProduceJsonState('payload', false, '{"x":1}'), 'valid');
  assert.equal(getProduceJsonState('payload', false, '{"x":'), 'invalid');
  assert.equal(parseSelectedJson('{"k":1}').ok, true);
  assert.equal(validateResetInput('offset', -1, ''), 'Offset must be a non-negative whole number');
  assert.deepEqual(
    computeTopicSubtotals([
      { topic: 'a', lag: 3 },
      { topic: 'b', lag: 10 },
      { topic: 'a', lag: 2 },
    ]),
    [
      ['b', 10],
      ['a', 5],
    ],
  );
  assert.equal(
    filterGroupList(
      [
        { group_id: 'g1', state: 'Stable', protocol_type: 'consumer', members: 1, total_lag: 0, lag_pending: false },
        { group_id: 'g2', state: 'Stable', protocol_type: 'consumer', members: 1, total_lag: 5, lag_pending: false },
      ],
      '',
      true,
    ).length,
    1,
  );
});
