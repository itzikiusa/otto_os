import test from 'node:test';
import assert from 'node:assert/strict';
import { Marked } from 'marked';
import {
  okfMetadata,
  sourceMatchesChangedPath,
  traceImpactedClaims,
} from '../src/modules/vault/okfMetadata.ts';
import {
  formatIndexAge,
  searchIndexNotice,
} from '../src/modules/vault/searchIndex.ts';
import {
  ottoRefMarkedExtension,
  parseOttoRef,
  parseVaultDeepLink,
  renderOttoRefPill,
} from '../src/modules/vault/ottoRefs.ts';

test('OT-31.01: traceImpactedClaims identifies affected paragraphs and leaves verified examples current', () => {
  const fm = {
    type: 'Reference',
    title: 'Orders & Health API',
    sources: [
      {
        resource: 'crates/otto-server/src/routes/orders.rs',
        section: 'Order Response Payload',
        claim: 'Returns order_id and total_cents',
        revision: 'abc1234',
      },
      {
        resource: 'crates/otto-server/src/routes/health.rs',
        section: 'Health Examples',
      },
    ],
    verified: [
      { by: 'human:alice', at: '2026-04-01T11:00:00Z', scope: 'Health Examples' },
    ],
  };
  const meta = okfMetadata(fm);
  assert.equal(meta.sources[0].section, 'Order Response Payload');
  assert.equal(meta.sources[0].revision, 'abc1234');
  assert.equal(meta.verified[0].scope, 'Health Examples');

  assert.equal(
    sourceMatchesChangedPath('routes/orders.rs', 'crates/otto-server/src/routes/orders.rs'),
    true,
  );
  assert.equal(
    sourceMatchesChangedPath('orders.rs', 'crates/otto-server/src/routes/preorders.rs'),
    false,
  );

  const raw = `---
type: Reference
---
## Order Response Payload
GET /api/orders returns order_id and total_cents.

Secondary paragraph under partially affected heading.

## Notes
Unreviewed notes sibling that is not in verified.scope.

## Health Examples
\`\`\`json
{"status":"ok"}
\`\`\`
`;
  const impact = traceImpactedClaims(raw, fm, ['crates/otto-server/src/routes/orders.rs']);
  assert.equal(impact.affectedClaims.length, 2);
  assert.equal(impact.affectedClaims[0].heading, 'Order Response Payload');
  assert.deepEqual(impact.unaffectedVerifiedSections, ['Health Examples']);
});

test('OT-31.03: searchIndexNotice reports previous complete index age during blue/green rebuild', () => {
  assert.equal(formatIndexAge(45), '45s old');
  assert.equal(formatIndexAge(185), '3m old');
  assert.equal(formatIndexAge(7300), '2h old');

  const notice = searchIndexNotice({
    state: 'rebuilding',
    indexed: 500,
    total: 1000,
    serving_previous_complete: true,
    active_index_age_secs: 185,
    generation: 1,
  });
  assert.match(notice, /500 of 1,000 notes staged/);
  assert.match(notice, /previous complete index \(3m old\)/);
  assert.match(notice, /until atomic replacement/);
});

test('OT-31.26: ottoRefs parses and routes otto://vault, otto://memory, and validated otto://design URIs', () => {
  const v = parseOttoRef('otto://vault/7/decisions/adr-012.md#Summary');
  assert.equal(v?.kind, 'vault');
  assert.equal(v?.vaultId, 7);
  assert.equal(v?.notePath, 'decisions/adr-012.md');
  assert.equal(v?.fragment, 'Summary');
  assert.equal(v?.route, 'vault/7/decisions/adr-012.md');
  // Route aligns with parseVaultDeepLink!
  const dl = parseVaultDeepLink(v!.route.split('/'));
  assert.deepEqual(dl, { vaultId: 7, path: 'decisions/adr-012.md' });

  const m = parseOttoRef('otto://memory/mem-42');
  assert.equal(m?.kind, 'memory');
  assert.equal(m?.id, 'mem-42');
  assert.equal(m?.route, 'settings/context-soul');

  const dApproved = parseOttoRef('otto://design/art-7@approved#hero');
  assert.equal(dApproved?.kind, 'design');
  assert.equal(dApproved?.selector, 'approved');
  assert.equal(dApproved?.fragment, 'hero');
  assert.equal(parseOttoRef('otto://design/art-7@v3')?.selector, 'v3');

  // Reject malformed selectors and path traversal.
  assert.equal(parseOttoRef('otto://design/art-7@draft'), null);
  assert.equal(parseOttoRef('otto://design/art-7@v0'), null);
  assert.equal(parseOttoRef('otto://vault/7/../secret.md'), null);
  assert.equal(parseOttoRef('otto://vault/0/a.md'), null);
  assert.equal(parseOttoRef('otto://memory/../bad'), null);

  // Markdown rendering emits safe clickable pills and strips trailing sentence punctuation.
  const marked = new Marked();
  marked.use(ottoRefMarkedExtension());
  const html = marked.parse(
    'See otto://vault/7/decisions/adr-012.md, [Policy](otto://memory/mem-42), and otto://design/art-7@approved.',
    { async: false },
  ) as string;
  assert.ok(html.includes('class="otto-ref otto-ref-vault"'), html);
  assert.ok(html.includes('href="#/vault/7/decisions/adr-012.md"'), html);
  assert.ok(html.includes('class="otto-ref otto-ref-memory"'), html);
  assert.ok(html.includes('data-raw="otto://memory/mem-42"'), html);
  assert.ok(html.includes('data-raw="otto://design/art-7@approved"'), html);

  const pill = renderOttoRefPill(m!, 'Token Policy');
  assert.ok(pill.includes('otto-ref-memory'));
  assert.ok(pill.includes('Token Policy'));
});
