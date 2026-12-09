import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadPrTemplate, prTemplatePaths } from '../src/modules/git/pr-template.ts';

test('G-348: template lookup follows the forge order', () => {
  const gh = prTemplatePaths('github');
  assert.deepEqual(gh.slice(0, 3), ['.github/pull_request_template.md', '.github/PULL_REQUEST_TEMPLATE.md', 'pull_request_template.md']);
  assert.ok(gh.indexOf('docs/pull_request_template.md') < gh.indexOf('.gitlab/merge_request_templates/Default.md'));
  assert.equal(prTemplatePaths('gitlab')[0], '.gitlab/merge_request_templates/Default.md');
});

test('G-348: the first existing text template at the source wins; none is empty', async () => {
  const asked: string[] = [];
  const files: Record<string, string> = { 'PULL_REQUEST_TEMPLATE.md': '## Checklist', 'docs/pull_request_template.md': 'later' };
  const get = async (url: string) => {
    asked.push(url);
    const p = decodeURIComponent(/path=([^&]+)/.exec(url)![1]);
    return { exists: p in files, content: files[p] ?? null, binary: false, truncated: false };
  };
  assert.equal(await loadPrTemplate(get, 'r1', 'feat/x', 'github'), '## Checklist');
  assert.ok(asked.every((u) => u.includes('rev=feat%2Fx')));
  assert.equal(await loadPrTemplate(async () => ({ exists: false, binary: false, truncated: false }), 'r1', 'main'), '');
  const big = 'x'.repeat(64 * 1024 + 1);
  assert.equal(await loadPrTemplate(async () => ({ exists: true, content: big, binary: false, truncated: false }), 'r1', 'main'), '');
});
