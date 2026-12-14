import assert from 'node:assert/strict';
import { test } from 'node:test';
import { connectionGuidance, connectionSummary, symptoms } from '../src/modules/mcp/connectionSummary.ts';

test('setup and connection recovery reflect the selected transport', () => {
  for (const transport of ['local', 'paired', 'direct'] as const) {
    assert.equal(connectionGuidance(transport, 'unknown'), connectionGuidance(transport, 'setup'));
    assert.equal(connectionGuidance(transport, 'negotiation'), symptoms.negotiation[1]);
  }
  assert.equal(connectionGuidance('unknown', 'unknown'), symptoms.unknown[1]);
  assert.match(connectionGuidance('local', 'setup'), /same Mac/);
  assert.match(connectionGuidance('local', 'unavailable'), /local helper/);
  assert.doesNotMatch(connectionGuidance('local', 'refused'), /host|network|address/);
  assert.match(connectionGuidance('paired', 'refused'), /Remote computers/);
  assert.match(connectionGuidance('direct', 'setup'), /localhost points back to the client/);
});

test('a cached list and a reported disconnect can both be true', () => {
  const report = connectionSummary({ elapsedMs: 42, enabled: true, lastSuccess: 1000 }, 'local', 'stale',
    { toolCheck: { result: 'visible', at: 1000 } });
  assert.match(report, /Reported symptom · Tools listed but disconnected/);
  assert.match(report, /Reported client tool list · Tools visible/);
  assert.match(report, /Otto catalog read · Succeeded/);
  assert.match(connectionGuidance('local', 'stale'), /affected session in \/mcp/);
  assert.doesNotMatch(connectionGuidance('direct', 'stale'), /helper|Bridge closed/);
});

test('a stopped local helper and an unavailable service have different recovery steps', () => {
  const stopped = connectionGuidance('local', 'closed');
  assert.match(stopped, /\/mcp.*Claude Code.*Reconnect/);
  assert.match(stopped, /Codex CLI.*codex resume.*same project/);
  for (const symptom of ['unavailable', 'refused'] as const) {
    const recovering = connectionGuidance('local', symptom);
    assert.match(recovering, /running local helper retries/);
    assert.doesNotMatch(recovering, /codex resume/);
  }
  for (const mode of ['unknown', 'direct', 'paired'] as const) {
    assert.doesNotMatch(connectionGuidance(mode, 'unavailable'), /codex resume/);
  }
});

test('a successful catalog read is independent of an external client session', () => {
  const read = { enabled: false, lastSuccess: 0, elapsedMs: 12.9, url: 'private', tools: ['private'], token_prefix: 'private' };
  const summary = connectionSummary(read, 'direct', 'negotiation');
  assert.match(summary, /Direct HTTP/);
  assert.match(summary, /Succeeded · 13 ms/);
  assert.match(summary, /External tools · Disabled/);
  assert.match(summary, /1970-01-01 00:00:00 UTC/);
  assert.match(summary, /negotiation · Unverified/);
  assert.doesNotMatch(summary, /private/);
});

test('absent or failed observations never imply the client connected', () => {
  const summary = connectionSummary({ enabled: null, elapsedMs: NaN, lastSuccess: null }, 'local', 'closed');
  assert.match(summary, /Failed · Unknown/);
  assert.match(summary, /None observed/);
  assert.match(summary, /External tools · Unknown/);
  assert.match(summary, /Local stdio bridge/);
});

test('a local outage and recovery cannot resolve or relabel a direct client report', () => {
  const history = [
    { enabled: true, elapsedMs: 3, lastSuccess: 1000 },
    { enabled: null, elapsedMs: 42, lastSuccess: 1000 },
    { enabled: false, elapsedMs: 7, lastSuccess: 3000 },
  ];
  const observation = { lastConnected: '2024-04-02T09:07', elapsedMs: 1900 };
  for (const symptom of ['reconnecting', 'unavailable', 'changed', 'denied'] as const) {
    const reports = history.map(read => connectionSummary(read, 'direct', symptom, observation));
    const client = reports.map(report => report.split('Otto catalog read')[0]);
    assert.equal(new Set(client).size, 1);
    assert.ok(client[0].includes(symptoms[symptom][0]));
    assert.match(client[0], /1900 ms/);
    assert.match(client[0], /Client connection and negotiation · Unverified/);
    assert.match(reports[1], /Failed · 42 ms[\s\S]*00:00:01 UTC/);
    assert.match(reports[2], /Succeeded · 7 ms[\s\S]*External tools · Disabled[\s\S]*00:00:03 UTC/);
  }
});

test('reported initialization time and the last known client success stay distinct from catalog timing', () => {
  const lastConnected = '2024-01-02T13:04';
  const when = new Date(lastConnected).toISOString().slice(0, 19).replace('T', ' ') + ' UTC';
  const summary = connectionSummary({ enabled: true, elapsedMs: 5.8, lastSuccess: null }, 'direct', 'negotiation',
    { elapsedMs: 5000, lastConnected });
  assert.ok(summary.includes('Reported phase · Initialization · 5000 ms'));
  assert.ok(summary.includes('Reported last client connection\n' + when));
  assert.ok(summary.includes('Succeeded · 6 ms'));
  assert.ok(summary.includes('Client connection and negotiation · Unverified'));
});

test('incomplete or invalid observations stay unknown and never copy arbitrary text', () => {
  for (const value of ['2024-02-31T13:04', '2100-01-01T00:00', 'not a time', '2024-05-01T12:00\nprivate']) {
    const summary = connectionSummary({ enabled: null, elapsedMs: Infinity, lastSuccess: NaN }, 'paired', 'unsupported',
      { elapsedMs: -5, lastConnected: value });
    assert.match(summary, /Paired remote bridge/);
    assert.match(summary, /Reported last client connection\nUnknown/);
    assert.match(summary, /Reported phase · Setup · Unknown/);
    assert.doesNotMatch(summary, /private|NaN|Infinity|2100/);
  }
});

test('client checks are dated, bounded observations independent of Otto catalog status', () => {
  const read = { enabled: true, elapsedMs: 3, lastSuccess: 2000 };
  const report = connectionSummary(read, 'paired', 'closed', { toolCheck: { result: 'missing', at: 1000 } });
  assert.match(report, /Tools missing · 1970-01-01 00:00:01 UTC/);
  assert.match(report, /Otto catalog read · Succeeded/);
  assert.match(connectionGuidance('paired', 'closed'), /client Mac/);
  for (const toolCheck of [{ result: 'private', at: 0 }, { result: 'visible', at: Infinity }]) {
    const text = connectionSummary(read, 'local', 'closed', { toolCheck: toolCheck as never });
    assert.match(text, /Reported client tool list · Not checked/);
    assert.doesNotMatch(text, /private|Infinity|Tools visible/);
  }
});

test('every client symptom has an explicit troubleshooting phase', () => {
  const phases = { setup: 'Setup', refused: 'Connection', negotiation: 'Initialization',
    closed: 'Reconnect', unsupported: 'Setup', catalog: 'Tool catalog', unknown: 'Unknown',
    reconnecting: 'Reconnect', unavailable: 'Connection', changed: 'Setup', denied: 'Access' } as const;
  for (const key of Object.keys(phases) as (keyof typeof phases)[]) {
    const summary = connectionSummary({ enabled: true, elapsedMs: 1, lastSuccess: 1 }, 'local', key, { elapsedMs: 0 });
    assert.ok(summary.includes('Reported phase · ' + phases[key] + ' · 0 ms'));
  }
});
