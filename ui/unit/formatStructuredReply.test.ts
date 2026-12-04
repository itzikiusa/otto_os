import assert from 'node:assert/strict';
import test from 'node:test';
import { formatStructuredReply } from '../src/modules/threads/runtime/formatStructuredReply.ts';

test('formatStructuredReply leaves normal prose and non-flow JSON untouched', () => {
  const prose = '# Hello\n\nJust regular markdown.';
  assert.equal(formatStructuredReply(prose), prose);

  const regularJson = JSON.stringify({ name: 'demo', dependencies: { svelte: '^5.0.0' } }, null, 2);
  assert.equal(formatStructuredReply(regularJson), regularJson);
});

test('formatStructuredReply renders complete Thread Flow JSON reports as clean Markdown', () => {
  const raw = JSON.stringify({
    summary: '# Platform baseline\n\nThe first candidates are **gamesmanagement** and `wallet`.',
    comparison: [{ metric: 'p99 latency', baseline: '420ms', after: '190ms', delta: '-54.8%' }],
    questions: [{ question: 'Include staging clusters?' }],
  });
  const out = formatStructuredReply(raw, true, false);
  assert.match(out, /^# Platform baseline\n\nThe first candidates are \*\*gamesmanagement\*\* and `wallet`\./);
  assert.match(out, /### Comparison/);
  assert.match(out, /\| p99 latency \| 420ms \| 190ms \| -54\.8% \|/);
  assert.match(out, /### Questions\n\n- Include staging clusters\?/);
  assert.doesNotMatch(out, /\\n\\n/);
});

test('formatStructuredReply smoothly unescapes streaming partial Flow JSON without trailing-escape glitches', () => {
  const partial = '{\n"summary": "# Platform baseline\\n\\n- **AWS RAM**: 461 MiB\\n- **CPU**: 2%\\';
  const out = formatStructuredReply(partial, true, true);
  assert.equal(out, '# Platform baseline\n\n- **AWS RAM**: 461 MiB\n- **CPU**: 2%');

  const fenced = '```json\n{"summary": "Line 1\\n\\nLine 2"}\n```';
  assert.equal(formatStructuredReply(fenced, true, false), 'Line 1\n\nLine 2');

  const leadingKeys = '{"verdict": "approve", "questions": [], "summary": "## Done\\n\\nAll green';
  assert.equal(formatStructuredReply(leadingKeys, true, true), '## Done\n\nAll green\n\n**Verdict:** approve');

  const extraKeys = JSON.stringify({
    summary: '# Baseline\n\nTwo OOM kills recorded.',
    baseline_evidence: ['pod-1'],
    backlog: ['stream responses'],
  });
  assert.equal(formatStructuredReply(extraKeys, true, false), '# Baseline\n\nTwo OOM kills recorded.');
});

test('ordinary threads preserve report-shaped JSON and partial JSON', () => {
  const raw = '{"verdict":"approve","summary":"Ready"}';
  const partial = raw.slice(0, -2);
  assert.equal(formatStructuredReply(raw, false, false), raw);
  assert.equal(formatStructuredReply(partial, false, true), partial);
  assert.equal(formatStructuredReply(partial, true, false), partial);
});

test('streamed task lists stay rendered while the closing fence arrives one backtick at a time', () => {
  const body = '```json\n{"tasks":[{"title":"Keep showing this"}]}\n';
  for (let ticks = 0; ticks <= 3; ticks++) {
    assert.equal(formatStructuredReply(body + '`'.repeat(ticks), true, true), '### Tasks\n\n1. **Keep showing this**');
  }
  assert.equal(formatStructuredReply('```json\n{"summary":"A literal }`', true, true), 'A literal }`');
});

test('single-section Flow replies render on their own', () => {
  const cases = [
    [{ tasks: [{ title: 'Inventory', description: 'Check services' }] }, /### Tasks\n\n1\. \*\*Inventory\*\*/],
    [{ findings: [{ title: 'Retry loop', severity: 'high', file_path: 'audit.ts', line_start: 9 }] }, /### Findings[\s\S]*Retry loop/],
    [{ questions: [{ question: 'Which cluster?' }] }, /### Questions\n\n- Which cluster\?/],
    [{ comparison: [{ metric: 'Latency', after: 12 }] }, /### Comparison[\s\S]*Latency/],
    [{ verdict: 'approve' }, /\*\*Verdict:\*\* approve/],
    [{ passed: false }, /\*\*Build gate:\*\* Failed/],
    [{ summary: 'Ready' }, /^Ready$/],
  ] as const;
  for (const [report, expected] of cases) {
    const raw = JSON.stringify(report);
    assert.match(formatStructuredReply(raw, true), expected);
    assert.equal(formatStructuredReply(raw), raw);
  }
});

test('streamed reports reveal completed sections and the partial top-level summary', () => {
  const tasks = JSON.stringify([{ summary: 'Nested', title: 'Check "quoted" text' }]);
  const leading = `{"tasks":${tasks},"summary":`;
  assert.equal(formatStructuredReply('{"tasks":[{"summary":"Nested"}', true, true), '_Writing structured report…_');
  const preview = '### Tasks\n\n1. **Check "quoted" text**';
  assert.equal(formatStructuredReply(leading, true, true), preview);
  assert.equal(formatStructuredReply(leading + '"Ready', true, true), `Ready\n\n${preview}`);
  assert.equal(
    formatStructuredReply(leading + '"Ready","verdict":"approve","questions":[', true, true),
    `Ready\n\n${preview}\n\n**Verdict:** approve`,
  );
  const finished = leading + '"Ready","verdict":"approve"}';
  assert.equal(formatStructuredReply(finished, true, true), formatStructuredReply(finished, true, false));
});

test('build gate reports escape table cells and show extra sections', () => {
  const raw = JSON.stringify({
    passed: true,
    summary: 'Ready',
    comparison: [{ metric: 'a|b\nc', after: 0 }],
    notes: ['Reviewed'],
    checks: [{ name: 'Unit', status: 'passed' }],
    changed_files: ['src/report.ts'],
  });
  const done = formatStructuredReply(raw, true, false);
  assert.match(done, /^Ready\n\n/);
  assert.ok(done.includes('| a\\|b c | — | 0 | — |'));
  assert.match(done, /### Notes\n\n- Reviewed/);
  assert.match(done, /### Checks\n\n- Unit · passed/);
  assert.match(done, /### Changed files\n\n- src\/report\.ts/);
  assert.match(done, /\*\*Build gate:\*\* Passed$/);
});
