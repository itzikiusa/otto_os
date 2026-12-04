// Syntax highlighting regression tests (ui/src/lib/hl.ts):
// - JSON with long summary lines (> 2000 chars) still highlights keys/strings/numbers;
// - YAML, Markdown, HTML/Svelte, Dockerfile, Protobuf, Groovy/Jenkinsfile, Bash,
//   PowerShell, SQL, etc. all resolve cleanly and emit hljs token spans.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { canonicalLang, ensureHljs, ensureHljsLanguage, highlightLines, langFromPath } from '../src/lib/hl.ts';

test('JSON blocks with >2000-char lines still highlight keys, strings, and numbers', async () => {
  await ensureHljs();
  const longSummary = 'x'.repeat(3000);
  const json = JSON.stringify({ summary: longSummary, count: 42, ok: true, questions: [{ question: 'Proceed?' }] }, null, 2);
  const lines = highlightLines(json, canonicalLang('json'));
  const joined = lines.join('\n');
  assert.match(joined, /class="hljs-attr"/, 'JSON keys emit hljs-attr');
  assert.match(joined, /class="hljs-string"/, 'JSON strings emit hljs-string');
  assert.match(joined, /class="hljs-number"/, 'JSON numbers emit hljs-number');
  assert.match(joined, /class="hljs-literal"/, 'JSON booleans emit hljs-literal');
});

test('multi-line block with one >16KB mega-line still highlights sibling lines and stays bounded', async () => {
  await ensureHljs();
  const mega = 'a'.repeat(20_000);
  const json = `{\n  "blob": "${mega}",\n  "count": 7\n}`;
  const lines = highlightLines(json, canonicalLang('json'));
  assert.equal(lines.length, 4);
  assert.match(lines[2], /class="hljs-attr"/, 'sibling line stays highlighted');
  assert.match(lines[2], /class="hljs-number"/, 'sibling number stays highlighted');

  // Prototype keys never collide with alias maps.
  assert.equal(canonicalLang('constructor'), null);
  assert.equal(canonicalLang('toString'), null);
  assert.equal(canonicalLang('__proto__'), null);
  assert.equal(langFromPath('constructor'), null);

  // Huge multi-thousand-line block with one mega-line highlights leading batch
  // and bounds synchronous fallback work.
  const many = ['{', `  "blob": "${mega}",`, ...Array.from({ length: 2500 }, (_, i) => `  "k${i}": ${i},`), '  "end": true', '}'].join('\n');
  const t0 = performance.now();
  const manyLines = highlightLines(many, 'json');
  const elapsed = performance.now() - t0;
  assert.equal(manyLines.length, 2504);
  assert.match(manyLines[2], /class="hljs-attr"/, 'first batch highlighted');
  assert.ok(elapsed < 500, `bounded fallback completed quickly (${elapsed.toFixed(1)} ms)`);
});

test('common and on-demand extended languages resolve and emit syntax spans', async () => {
  await ensureHljs();
  const commonCases: [string, string][] = [
    ['yaml', 'apiVersion: argoproj.io/v1alpha1\nkind: Rollout\nreplicas: 4'],
    ['yml', 'enabled: true\nport: 8080'],
    ['md', '# Heading\n\n- **bold** and `code`'],
    ['html', '<div class="card"><span>Hello</span></div>'],
    ['svelte', '<button class="btn">Click</button>'],
    ['bash', 'export FOO="bar"\nif [ -n "$FOO" ]; then echo "$FOO"; fi'],
    ['sql', 'SELECT id, name FROM pods WHERE status = \'Running\' LIMIT 10;'],
    ['toml', '[package]\nname = "otto"\nversion = "0.7.8"'],
  ];
  for (const [tag, sample] of commonCases) {
    const lang = canonicalLang(tag);
    assert.ok(lang, `canonicalLang(${tag}) resolved`);
    const html = highlightLines(sample, lang).join('\n');
    assert.match(html, /class="hljs-/, `${tag} (${lang}) emitted hljs token spans`);
  }

  // On-demand extended grammars load cleanly only when requested.
  const extraCases: [string, string][] = [
    ['dockerfile', 'FROM rust:1.85\nRUN cargo build --release'],
    ['proto', 'syntax = "proto3";\nmessage User { string id = 1; }'],
    ['jenkinsfile', 'pipeline { agent any; stages { stage("Build") { steps { sh "make" } } } }'],
    ['powershell', '$name = "Otto"\nWrite-Host $name'],
  ];
  for (const [tag, sample] of extraCases) {
    const ok = await ensureHljsLanguage(tag);
    assert.equal(ok, true, `ensureHljsLanguage(${tag}) loaded`);
    const lang = canonicalLang(tag);
    assert.ok(lang, `canonicalLang(${tag}) resolved after on-demand load`);
    const html = highlightLines(sample, lang).join('\n');
    assert.match(html, /class="hljs-/, `${tag} (${lang}) emitted hljs token spans`);
  }
  assert.equal(langFromPath('Dockerfile'), 'dockerfile');
  assert.equal(langFromPath('Jenkinsfile'), 'groovy');
  assert.equal(langFromPath('service.proto'), 'protobuf');
  assert.equal(langFromPath('deploy.yml'), 'yaml');
  assert.equal(langFromPath('README.md'), 'markdown');
  assert.equal(langFromPath('index.html'), 'xml');
});
