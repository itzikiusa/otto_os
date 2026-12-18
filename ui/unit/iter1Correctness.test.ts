import { test, describe } from 'node:test';
import assert from 'node:assert/strict';
import { safeJsonParse, safeJsonParseResult, safeJsonParseWith } from '../src/lib/safeJson.ts';
import {
  clearIntlCache,
  compareStrings,
  formatDate,
  formatDateTime,
  formatNumber,
  formatRelativeTime,
  formatTime,
  getCollator,
  getDateTimeFormat,
  getNumberFormat,
  intlCacheStats,
} from '../src/lib/intlCache.ts';
import {
  clearRegExpCache,
  compileSafeRegExp,
  escapeRegExp,
  regExpCacheSize,
} from '../src/lib/regexCache.ts';
import { escapeHtml, unescapeHtml } from '../src/lib/html.ts';
import { isExternalHref, isNetworkPath, urlOk } from '../src/lib/sanitize.ts';

describe('safeJsonParse', () => {
  test('returns fallback for null, undefined, empty, and malformed JSON', () => {
    assert.deepEqual(safeJsonParse(null, { a: 1 }), { a: 1 });
    assert.deepEqual(safeJsonParse(undefined, [1, 2]), [1, 2]);
    assert.equal(safeJsonParse('', 'default'), 'default');
    assert.deepEqual(safeJsonParse('{broken', {}), {});
    assert.equal(safeJsonParse('undefined', 42), 42);
  });

  test('parses valid JSON values accurately', () => {
    assert.deepEqual(safeJsonParse<{ ok: boolean }>('{"ok":true}', { ok: false }), { ok: true });
    assert.deepEqual(safeJsonParse<number[]>('[1,2,3]', []), [1, 2, 3]);
    assert.equal(safeJsonParse<number>('0', 99), 0);
    assert.equal(safeJsonParse<boolean>('false', true), false);
    assert.equal(safeJsonParse<string | null>('null', 'x'), null);
  });

  test('safeJsonParseWith validates parsed payload against type guard', () => {
    const isStringArr = (v: unknown): v is string[] =>
      Array.isArray(v) && v.every((x) => typeof x === 'string');
    assert.deepEqual(safeJsonParseWith('["a","b"]', isStringArr, []), ['a', 'b']);
    assert.deepEqual(safeJsonParseWith('[1,2]', isStringArr, ['fallback']), ['fallback']);
    assert.deepEqual(safeJsonParseWith('not-json', isStringArr, ['fallback']), ['fallback']);
  });

  test('safeJsonParseResult returns discriminated ok/error without throwing', () => {
    const ok = safeJsonParseResult<{ k: string }>('{"k":"v"}');
    assert.equal(ok.ok, true);
    if (ok.ok) assert.deepEqual(ok.value, { k: 'v' });

    const bad = safeJsonParseResult('{bad');
    assert.equal(bad.ok, false);
    const empty = safeJsonParseResult('');
    assert.equal(empty.ok, false);
  });
});

describe('intlCache', () => {
  test('reuses formatter instances regardless of option property order', () => {
    clearIntlCache();
    const f1 = getDateTimeFormat('en-US', { hour: '2-digit', minute: '2-digit' });
    const f2 = getDateTimeFormat('en-US', { minute: '2-digit', hour: '2-digit' });
    assert.strictEqual(f1, f2);

    const n1 = getNumberFormat('en-US', { maximumFractionDigits: 2, useGrouping: true });
    const n2 = getNumberFormat('en-US', { useGrouping: true, maximumFractionDigits: 2 });
    assert.strictEqual(n1, n2);

    const c1 = getCollator('en-US', { sensitivity: 'base' });
    const c2 = getCollator('en-US', { sensitivity: 'base' });
    assert.strictEqual(c1, c2);
  });

  test('formats numbers, dates, times, relative times, and compares strings', () => {
    clearIntlCache();
    assert.equal(formatNumber(1234567.89, { maximumFractionDigits: 2 }, 'en-US'), '1,234,567.89');
    const epoch = Date.UTC(2026, 0, 15, 14, 30, 0);
    assert.ok(formatDateTime(epoch, { timeZone: 'UTC', year: 'numeric', month: 'short', day: 'numeric' }, 'en-US').includes('2026'));
    assert.ok(formatDate(epoch, { timeZone: 'UTC', year: 'numeric' }, 'en-US').includes('2026'));
    assert.ok(formatTime(epoch, { timeZone: 'UTC', hour: '2-digit', minute: '2-digit', hour12: false }, 'en-US').includes('14:30'));
    assert.equal(formatDateTime('not-a-date'), 'not-a-date');
    assert.equal(formatRelativeTime(-2, 'day', { numeric: 'auto' }, 'en-US'), '2 days ago');
    assert.equal(compareStrings('Alpha', 'alpha', { sensitivity: 'base' }, 'en-US'), 0);
  });

  test('bounds cache size to prevent unbounded growth', () => {
    clearIntlCache();
    for (let i = 0; i < 100; i++) {
      getNumberFormat('en-US', { minimumIntegerDigits: (i % 21) + 1, minimumFractionDigits: i % 5, maximumFractionDigits: (i % 5) + (i % 3) });
    }
    const stats = intlCacheStats();
    assert.ok(stats.number <= 65, `expected bounded number cache, got ${stats.number}`);
  });
});

describe('regexCache', () => {
  test('returns null on invalid regex syntax without throwing and negative-caches safely', () => {
    clearRegExpCache();
    assert.equal(compileSafeRegExp('[unclosed'), null);
    assert.equal(compileSafeRegExp('(abc', 'i'), null);
    assert.equal(compileSafeRegExp('abc', 'invalidflags'), null);
  });

  test('caches compiled instances and resets lastIndex for global/sticky regexes', () => {
    clearRegExpCache();
    const re1 = compileSafeRegExp('foo', 'g');
    assert.ok(re1);
    assert.equal(re1.test('foo bar'), true);
    assert.equal(re1.lastIndex, 3);

    // Next fetch from cache resets lastIndex to 0
    const re2 = compileSafeRegExp('foo', 'g');
    assert.ok(re2);
    assert.strictEqual(re1, re2);
    assert.equal(re2.lastIndex, 0);
    assert.equal(re2.test('foo'), true);
  });

  test('escapeRegExp escapes all metacharacters and cache evicts past capacity', () => {
    clearRegExpCache();
    const literal = 'a.b*c+d?^$()[]{}|\\';
    const re = compileSafeRegExp(`^${escapeRegExp(literal)}$`);
    assert.ok(re);
    assert.equal(re.test(literal), true);
    assert.equal(re.test('axb'), false);

    for (let i = 0; i < 180; i++) compileSafeRegExp(`pattern_${i}`);
    assert.ok(regExpCacheSize() <= 128, `expected bounded regex cache <= 128, got ${regExpCacheSize()}`);
  });
});

describe('HTML escaping & URL sanitization edge cases', () => {
  test('escapeHtml escapes all five dangerous characters and unescapeHtml decodes once', () => {
    const payload = `<img src="x" onerror='alert("xss" & 1)'>`;
    const escaped = escapeHtml(payload);
    assert.equal(escaped.includes('<'), false);
    assert.equal(escaped.includes('>'), false);
    assert.equal(escaped.includes('"'), false);
    assert.equal(escaped.includes("'"), false);
    assert.equal(unescapeHtml(escaped), payload);
    // Double-encoded entity decodes only once
    assert.equal(unescapeHtml('&amp;lt;script&amp;gt;'), '&lt;script&gt;');
  });

  test('urlOk and external link classifiers block javascript:, svg data:, and spoofed schemes', () => {
    assert.equal(urlOk('javascript:alert(1)', 'a'), false);
    assert.equal(urlOk('  java\tscript:alert(1)', 'a'), false);
    assert.equal(urlOk('vbscript:msgbox(1)', 'a'), false);
    assert.equal(urlOk('data:text/html,<script>alert(1)</script>', 'a'), false);
    assert.equal(urlOk('data:image/svg+xml,<svg onload=alert(1)>', 'img'), false);
    assert.equal(urlOk('data:image/png;base64,AAAA', 'img'), true);
    assert.equal(urlOk('data:image/png;base64,AAAA', 'a'), false);
    assert.equal(urlOk('https://example.com/path', 'a'), true);
    assert.equal(urlOk('mailto:test@example.com', 'a'), true);
    assert.equal(urlOk('/relative/path', 'a'), true);

    assert.equal(isNetworkPath('//evil.example/x'), true);
    assert.equal(isNetworkPath('/\\evil.example/x'), true);
    assert.equal(isExternalHref('https://example.com'), true);
    assert.equal(isExternalHref('//evil.example/x'), true);
    assert.equal(isExternalHref('/local/page'), false);
  });
});
