// OT-24.02: structured capability diff formatting & ToolsTab acknowledge clearing.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  formatDiffValue,
  severityBadge,
  shortHash,
  type CapabilityDiff,
} from '../src/modules/mcp/toolCapabilityDiff.ts';
import { componentFunctions } from './componentFunctions.ts';

test('capability diff helpers classify expansion vs narrowing and format before/after values', () => {
  assert.deepEqual(severityBadge('expansion'), { label: 'Expanded', tone: 'warn' });
  assert.deepEqual(severityBadge('restriction'), { label: 'Narrowed', tone: 'ok' });
  assert.deepEqual(severityBadge('changed'), { label: 'Changed', tone: 'info' });

  assert.equal(formatDiffValue(['dev', 'staging', 'production']), '["dev","staging","production"]');
  assert.equal(formatDiffValue(undefined), '—');
  assert.equal(formatDiffValue(null), 'none');
  assert.equal(formatDiffValue(true), 'true');
  assert.equal(shortHash('abcdef1234567890'), 'abcdef1234');
  assert.equal(shortHash(null), '—');
});

test('acknowledging a tool clears its pending capabilityDiff entry in ToolsTab', async () => {
  const diff: CapabilityDiff = {
    tool_name: 'deploy_app',
    old_hash: '1111111111abcdef',
    new_hash: '2222222222fedcba',
    has_expansion: true,
    standing_permissions_suspended: true,
    summary: "Parameter 'target' expanded accepted targets with 1 new value(s); standing permissions suspended until administrator review",
    changes: [
      {
        kind: 'target_enum_expanded',
        field: 'target',
        severity: 'expansion',
        summary: "Parameter 'target' expanded accepted targets with 1 new value(s)",
        before: ['staging'],
        after: ['staging', 'production'],
      },
    ],
  };

  const tab = componentFunctions(
    new URL('../src/modules/mcp/ToolsTab.svelte', import.meta.url),
    ['patchTool', 'replaceTool'],
    {
      busyTool: {},
      tools: [{ id: 't1', name: 'deploy_app', changed_since_review: true }],
      capabilityDiffs: { deploy_app: diff },
      mcpCpApi: {
        cpPatchTool: async (id: string) => ({ id, name: 'deploy_app', changed_since_review: false }),
      },
      toastError: () => assert.fail('unexpected error toast'),
    },
  );

  await tab.patchTool({ id: 't1', name: 'deploy_app' }, { acknowledge: true });
  assert.equal(tab.tools[0].changed_since_review, false);
  assert.equal(tab.capabilityDiffs.deploy_app, undefined);
});
