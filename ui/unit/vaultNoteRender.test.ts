import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { OFF_THREAD_MIN_BYTES, plainPreview, renderFailurePlan, rendersOffThread } from '../src/modules/vault/noteRenderPlan.ts';

function loadToggleMarkdownTask(): (raw: string, taskIndex: number) => string | null {
  const src = readFileSync(new URL('../src/modules/vault/noteDomHelpers.ts', import.meta.url), 'utf8');
  const js = ts.transpileModule(src, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const mod = { exports: {} as Record<string, unknown> };
  runInNewContext(js, { module: mod, exports: mod.exports, require: () => ({}) });
  return mod.exports.toggleMarkdownTask as (raw: string, taskIndex: number) => string | null;
}

test('only notes over 64 KB leave the main thread', () => {
  assert.equal(OFF_THREAD_MIN_BYTES, 64 * 1024);
  assert.equal(rendersOffThread(''), false);
  assert.equal(rendersOffThread('x'.repeat(OFF_THREAD_MIN_BYTES)), false);
  assert.equal(rendersOffThread('x'.repeat(OFF_THREAD_MIN_BYTES + 1)), true);
});

test('the placeholder is the escaped plain body, marked busy', () => {
  const html = plainPreview('# Title\n<script>alert("x")</script> & \'q\'');
  assert.match(html, /^<pre class="note-plain" aria-busy="true">/);
  assert.ok(!html.includes('<script>'));
  assert.ok(html.includes('&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;q&#39;'));
  assert.ok(html.endsWith('</pre>'));
});

test('a timed-out worker render never re-runs on the main thread (S18-305)', () => {
  // Only a worker that failed to LOAD falls back to the main-thread parse.
  assert.equal(renderFailurePlan('load', false), 'main-thread');
  // The note that hung the worker would hang the UI the same way.
  assert.equal(renderFailurePlan('timeout', false), 'timed-out');
  assert.equal(renderFailurePlan('timeout', true), 'timed-out');
  // Renders queued behind it get one retry on a fresh worker, then give up.
  assert.equal(renderFailurePlan('recycled', false), 'retry');
  assert.equal(renderFailurePlan('recycled', true), 'timed-out');
});

test('toggleMarkdownTask skips fenced code blocks including inside blockquotes (#64)', () => {
  const toggleMarkdownTask = loadToggleMarkdownTask();
  const md = [
    '> ```markdown',
    '> - [ ] code example inside quoted fence',
    '> ```',
    '',
    '````markdown',
    '```',
    '- [ ] inner three-tick example inside four-tick fence',
    '```',
    '````',
    '',
    '> ~~~',
    '> - [ ] unclosed quoted fence example',
    '',
    '- [ ] real first task',
    '> - [ ] real quoted task',
  ].join('\n');

  const afterFirst = toggleMarkdownTask(md, 0);
  assert.ok(afterFirst !== null);
  assert.ok(afterFirst.includes('> - [ ] code example inside quoted fence'), 'quoted fence example must stay untouched');
  assert.ok(afterFirst.includes('- [ ] inner three-tick example inside four-tick fence'), '4-backtick fence must stay untouched');
  assert.ok(afterFirst.includes('> - [ ] unclosed quoted fence example'), 'unclosed quoted fence must stay untouched');
  assert.ok(afterFirst.includes('- [x] real first task'), 'first real task should toggle');

  const afterSecond = toggleMarkdownTask(afterFirst, 1);
  assert.ok(afterSecond !== null);
  assert.ok(afterSecond.includes('> - [x] real quoted task'), 'real quoted task outside fence should toggle');
});
