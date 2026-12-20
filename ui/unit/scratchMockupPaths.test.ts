import { test } from 'node:test';
import assert from 'node:assert/strict';
import { commonFolder, contents, memberLink } from '../src/modules/ide/mockups/mockupPaths.ts';

const here = 'Study/pages/menu.html';
const all = [here, 'Study/index.html', 'Study/pages/Next 2.html', 'Study/style.css', 'Study/img/logo.svg'];
const files = new Set(all);
const follow = (href: string) => memberLink(here, href, files);

test('ZIP navigation keeps links relative to their page, including anchors and a single wrapper folder', () => {
  assert.deepEqual(follow('#part%202'), { entry: here, fragment: 'part 2' });
  assert.deepEqual(follow('../'), { entry: 'Study/index.html', fragment: '' });
  assert.deepEqual(follow('/'), { entry: 'Study/index.html', fragment: '' });
  assert.deepEqual(follow('/style.css'), { entry: 'Study/style.css', fragment: '' });
  assert.deepEqual(memberLink(here, '../v2.1', new Set([...all, 'Study/v2.1/index.html'])), {
    entry: 'Study/v2.1/index.html', fragment: '',
  });
  assert.deepEqual(follow('./Next%202.html?mobile=yes#details'), { entry: all[2], fragment: 'details' });
  assert.equal(memberLink(here, '/style.css', new Set([...all, 'Other/style.css'])), null);
  assert.deepEqual(memberLink('', '#overview', new Set([''])), { entry: '', fragment: 'overview' });
});

test('archive links cannot escape the virtual root, reach a host route or smuggle in another path', () => {
  for (const link of ['///style.css', 'https://outside/', 'file:///style.css', '/api/v1/settings',
    '../%2Fstyle.css', '..%5cstyle.css', '%2e%2e/%2e%2e/../Study/style.css', '../bad%ZZ', '../style.css#%00',
    '/style.css#' + 'a'.repeat(501), 'missing', 'javascript:void(0)', '/%00', '/style.css\u0000', '#%']) {
    assert.equal(follow(link), null, link);
  }
});

test('browsing the ZIP lists immediate children, and search can reach other folders', () => {
  assert.equal(commonFolder(all), 'Study/');
  assert.equal(commonFolder([...all, 'Study 2/index.html']), '');
  assert.deepEqual(contents(all, 'Study/', ''), {
    folders: ['Study/img/', 'Study/pages/'], items: ['Study/index.html', 'Study/style.css'],
  });
  assert.deepEqual(contents(all, 'Study/img/', ' nExT '), { folders: [], items: [all[2]] });
});
