import { test } from 'node:test';
import assert from 'node:assert/strict';
import { flattenJsonTree } from '../src/modules/api/jsonTreeRows.ts';
import { childPath, preview } from '../src/lib/api/jsonTree.ts';
import { validateMultipartFile, MULTIPART_FILE_MAX_BYTES } from '../src/modules/api/builderHelpers.ts';

test('flattenJsonTree enforces one shared row budget across all expanded branches', () => {
  // 50 branches × 20 children = 1,000+ nodes if all expanded during search.
  const payload: Record<string, Record<string, string>> = {};
  for (let b = 0; b < 50; b++) {
    const branch: Record<string, string> = {};
    for (let c = 0; c < 20; c++) branch[`k_${c}`] = `match_${b}_${c}`;
    payload[`branch_${b}`] = branch;
  }
  const res = flattenJsonTree({
    value: payload,
    isOpen: () => true,
    hits: new Set(['$.branch_0.k_0']),
    shown: {},
    childPath,
    preview,
    rowBudget: 120,
    branchPage: 200,
  });
  assert.equal(res.budgetCapped, true);
  assert.equal(res.rows.length, 120);
});

test('validateMultipartFile rejects oversized single or aggregate attachments before FileReader runs', () => {
  assert.equal(validateMultipartFile(1024, [], 0), null);
  assert.ok(validateMultipartFile(MULTIPART_FILE_MAX_BYTES + 1, [], 0)?.includes('limit'));
  // Existing 12 MiB file (base64 length = 16 MiB) + new 10 MiB file exceeds 20 MiB total.
  const existing = [{ type: 'file', value: 'A'.repeat(16 * 1024 * 1024) }];
  assert.ok(validateMultipartFile(10 * 1024 * 1024, existing, 1)?.includes('Total multipart'));
  // Replacing index 0 excludes its old size from the aggregate check.
  assert.equal(validateMultipartFile(10 * 1024 * 1024, existing, 0), null);
});
