import assert from 'node:assert/strict';
import { test } from 'node:test';
import type { DiffResp, RuntimeReplay, VaultNote } from '../src/lib/api/types.ts';
import {
  selectedDiff, selectedNote, selectedThread, sourceRequest, validExcerpt,
} from '../src/modules/threads/runtime/workspaceContext.ts';
import {
  addComposerContext, assembleComposerMessage,
} from '../src/modules/threads/runtime/composerContext.ts';

const repo = { id: 'r', name: 'Harbor' };

test('source shortcuts apply only at the end of a draft outside examples and filenames', () => {
  for (const text of ['a@vault', '@vault/file.md', '@vault.md', 'See @git:diff above', '@thread:', '"@thread:x"', '```md\n@vault']) {
    assert.equal(sourceRequest(text), null);
  }
  assert.deepEqual(sourceRequest('Explain\n@thread:A-32 '), { source: 'threads', query: 'A-32', replacement: 'Explain' });
  assert.deepEqual(sourceRequest('```\n@vault\n```\n@git:diff'), { source: 'changes', query: '', replacement: '```\n@vault\n```' });
  assert.deepEqual(sourceRequest('@vault'), { source: 'vault', query: '', replacement: '' });
});

test('workspace previews honor draft limits, disclose clipping and preserve valid UTF-8', () => {
  const vault = { id: 8, name: 'Design' };
  assert.throws(() => selectedNote(vault, 'empty.md', { raw: '\n' } as VaultNote), /empty/);
  const result = selectedNote(vault, 'x'.repeat(600), { raw: 'a' + '🌳'.repeat(100_000) } as VaultNote);
  assert.ok(result.item.id.startsWith('vault:'));
  assert.ok(result.item.id.length <= 512 && result.item.label.length <= 256);
  assert.equal(result.limited, true);
  assert.match(result.item.text, /excerpt ends here/);
  assert.equal(Buffer.from(result.item.text).toString('utf8'), result.item.text);
  assert.ok(validExcerpt(result.item.text));
  assert.ok(!validExcerpt('  '));
  assert.ok(!validExcerpt('🌳'.repeat(32_769)));
  assert.ok(validExcerpt('🌳'.repeat(32_768)));
});

test('diff selection refuses stale or binary paths and identifies partial hunks', () => {
  const diff = { files: [
    { path: 'video', is_binary: true, hunks: [] },
    { path: 'a', hunks: [{ header: '@@ -1 +1 @@', lines: [{ old_line: 1, origin: 'del', content: 'discard' }] }] },
  ], truncated: true } as unknown as DiffResp;
  assert.throws(() => selectedDiff(repo, 'missing', diff), /no longer/);
  assert.throws(() => selectedDiff(repo, 'video', diff), /No text diff/);
  const result = selectedDiff(repo, 'a', diff);
  assert.equal(result.limited, true);
  assert.match(result.item.text, /\[old 1\] -discard/);
  assert.match(result.item.text, /Working tree/);
});

test('thread selection omits interrupted prompts, shows previous omissions and replaces prior selections', () => {
  const row = { key: 'abc', label: 'Prior task', detail: 'Claude' };
  const replay = (status: string) => ({
    kind: 'snapshot',
    snapshot: {
      has_older: true, turns: [{ id: 't1', status: 'completed' }],
      turn_items: [{ turn_id: 't1', type: 'user_message', status, text: 'New requirement' }],
    },
  }) as unknown as RuntimeReplay;
  assert.throws(() => selectedThread(row, replay('interrupted')), /no completed/);
  const result = selectedThread(row, replay('completed'));
  assert.equal(result.limited, true);
  const edited = addComposerContext([result.item], { ...result.item, text: 'Reviewed' });
  assert.equal(edited.length, 1);
  assert.equal(assembleComposerMessage('Explain', edited), 'Explain\n\n--- Related thread excerpt: Prior task ---\nReviewed');
});
