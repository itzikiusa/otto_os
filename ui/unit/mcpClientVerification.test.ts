// OT-24.01: independent per-client post-upgrade verification UI helpers.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  sortClientsForReview,
  statusBadge,
  transportLabel,
  upgradeHeadline,
  type McpClientUpgradeSummary,
  type McpClientVerificationRecord,
} from '../src/modules/mcp/clientVerification.ts';

function client(
  overrides: Partial<McpClientVerificationRecord> & Pick<McpClientVerificationRecord, 'client_id' | 'client_name' | 'transport' | 'status'>,
): McpClientVerificationRecord {
  return {
    daemon_version_matches: overrides.status === 'verified' || overrides.status === 'partial',
    handshake_verified: overrides.status === 'verified' || overrides.status === 'partial',
    catalog_verified: overrides.status === 'verified',
    read_verified: overrides.status === 'verified',
    ...overrides,
  };
}

test('upgrade with two local clients and one paired Mac orders failing/stale clients first and summarizes independently', () => {
  const localVerified = client({
    client_id: 'local_stdio:claude-code:local',
    client_name: 'claude-code',
    transport: 'local_stdio',
    status: 'verified',
    catalog_tool_count: 42,
    read_tool_name: 'otto.list_workspaces',
  });
  const localStale = client({
    client_id: 'local_stdio:codex-cli:local',
    client_name: 'codex-cli',
    transport: 'local_stdio',
    status: 'stale',
    daemon_version_seen: '0.9.0',
    repair: {
      code: 'restart_codex_bridge',
      title: 'Restart Codex CLI local bridge for codex-cli',
      steps: ['Exit Codex CLI and run codex resume.'],
      command: 'codex resume',
    },
  });
  const pairedFailed = client({
    client_id: 'paired_remote:cursor:studio-mac',
    client_name: 'cursor',
    transport: 'paired_remote',
    peer_label: 'studio-mac.local',
    status: 'failed',
    last_error: 'TLS certificate fingerprint mismatch',
    repair: {
      code: 'update_paired_certificate',
      title: 'Re-verify TLS certificate on studio-mac.local',
      steps: ['Copy fingerprint from Settings → Daemon.'],
    },
  });

  const ordered = sortClientsForReview([localVerified, localStale, pairedFailed]);
  assert.deepEqual(
    ordered.map((c) => c.client_id),
    [pairedFailed.client_id, localStale.client_id, localVerified.client_id],
  );

  const summary: McpClientUpgradeSummary = {
    daemon_version: '0.10.0',
    daemon_boot_id: 'boot-2',
    upgraded_at: '2026-12-20T18:00:00Z',
    total: 3,
    verified: 1,
    partial: 0,
    stale: 1,
    failed: 1,
    unverified: 0,
    all_verified: false,
    clients: [localVerified, localStale, pairedFailed],
  };
  const headline = upgradeHeadline(summary);
  assert.match(headline, /Daemon v0\.10\.0/);
  assert.match(headline, /1 verified/);
  assert.match(headline, /1 stale/);
  assert.match(headline, /1 failed/);

  assert.equal(transportLabel('local_stdio'), 'Local bridge');
  assert.equal(transportLabel('paired_remote'), 'Paired Mac');
  assert.equal(transportLabel('direct_http'), 'Direct HTTP');
  assert.equal(statusBadge('verified').tone, 'ok');
  assert.equal(statusBadge('stale').tone, 'warn');
  assert.equal(statusBadge('failed').tone, 'bad');
  assert.equal(statusBadge('partial').tone, 'info');
  assert.equal(statusBadge('unverified').tone, 'neutral');
});

test('all-verified and empty summaries render clear status copy', () => {
  const empty: McpClientUpgradeSummary = {
    daemon_version: '0.10.0',
    daemon_boot_id: 'boot-2',
    upgraded_at: '2026-12-20T18:00:00Z',
    total: 0,
    verified: 0,
    partial: 0,
    stale: 0,
    failed: 0,
    unverified: 0,
    all_verified: false,
    clients: [],
  };
  assert.match(upgradeHeadline(empty), /No external MCP clients observed yet/);

  const allOk: McpClientUpgradeSummary = {
    ...empty,
    total: 3,
    verified: 3,
    all_verified: true,
  };
  assert.match(upgradeHeadline(allOk), /All 3 connected clients verified/);
});
