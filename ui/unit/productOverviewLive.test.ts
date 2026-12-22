// Overview's inline Jira editors beside changes made elsewhere, and the pasted
// screenshots in a story body.
import assert from 'node:assert/strict';
import test from 'node:test';
import { flush, initComponent, loadRunes, reactive } from './componentInit.ts';

const { bodyImageIds, fillBodyImages } = loadRunes('modules/product/bodyImages', { real: ['lib/html'] });

const story = (title: string) => ({ story: { id: 'A', title, source_kind: 'jira', source_key: 'K-1', tags: '' }, source: { body_md: '' } });

test('an open title editor says when the title changed elsewhere, and keeps the typed one', () => {
  const product = Object.assign(reactive({ detail: story('Old') as object, selectedId: 'A', stories: [] }), {
    onSync: () => () => {}, keepText: () => () => {},
  });
  const { c, destroy } = initComponent('modules/product/OverviewTab.svelte', {
    imports: { 'lib/stores/product.svelte': { product } },
    expose: ['beginEditTitle', 'cancelEditTitle', 'titleDraft', 'titleChanged'],
  });
  c.beginEditTitle();
  c.titleDraft = 'Mine';
  flush();
  assert.equal(c.titleChanged, false);
  product.detail = story('Theirs');
  flush();
  assert.equal(c.titleChanged, true);
  assert.equal(c.titleDraft, 'Mine');
  c.cancelEditTitle();
  c.beginEditTitle();
  flush();
  assert.equal(c.titleChanged, false, 'a fresh editor starts from the new title');
  assert.equal(c.titleDraft, 'Theirs');
  destroy();
});

test('pasted screenshots: known blobs become images, unknown tokens stay', () => {
  const html = '<p>![a &amp; $& "b"](attachment:X1) ![c](attachment:Y2) ![a](attachment:X1)</p>';
  assert.deepEqual(bodyImageIds(html), ['X1', 'Y2', 'X1']);
  const out = fillBodyImages(html, { X1: 'blob:1' });
  assert.equal(out.match(/<img class="body-attachment"/g)?.length, 2);
  assert.match(out, /alt="a &amp; \$&amp; &quot;b&quot;" src="blob:1"/);
  assert.match(out, /!\[c\]\(attachment:Y2\)/);
  assert.equal(bodyImageIds('<p>none</p>').length, 0);
});
