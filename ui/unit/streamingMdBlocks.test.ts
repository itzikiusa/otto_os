// P1-007: a streaming answer renders each settled block once. It used to
// re-render the whole settled prefix on every new paragraph (O(P²) marked +
// hljs + sanitize) and hand Markdown.svelte one html string, so every 32 ms
// flush replaced the message's whole DOM — Mermaid diagrams re-drawn and
// workspace images re-fetched through /fs/raw on every delta.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  advanceStreamingMarkdown,
  createStreamingMdCursor,
  renderOpenFenceHtml,
  splitStreamingMarkdown,
  streamingBlocksRenderer,
} from '../src/modules/agents/conversation/streamingMd.ts';

const para = (i: number): string => `Paragraph ${i}: ${'prose that keeps going for a while. '.repeat(6).trim()}\n\n`;
const doc =
  '# Title\n\n' +
  Array.from({ length: 40 }, (_, i) => para(i) + (i % 5 === 0 ? `\`\`\`ts\nconst a = ${i};\n\nconst b = 2;\n\`\`\`\n\n` : '')).join('') +
  '```mermaid\ngraph TD\n  A --> B\n```\n\nThe end.';

test('streamed in 40-char deltas, every settled block renders exactly once and keeps its html', () => {
  // Settled-block renders only (the open tail renders on every delta).
  const renders = new Map<string, number>();
  let tailNow = '';
  const render = (md: string): string => {
    if (md !== tailNow) renders.set(md, (renders.get(md) ?? 0) + 1);
    return `<x>${md.length}</x>`;
  };
  const next = streamingBlocksRenderer(render);
  const seen: string[] = [];
  for (let n = 40; n < doc.length + 40; n += 40) {
    const md = doc.slice(0, n);
    const { blocks, tail } = splitStreamingMarkdown(md);
    tailNow = tail;
    const parts = next(md);
    assert.equal(parts.length, blocks.length + (tail ? 1 : 0));
    // A settled block's html is the very string it had on the delta before.
    for (let i = 0; i < Math.min(seen.length, blocks.length); i++) assert.equal(parts[i], seen[i], `block ${i} re-rendered`);
    seen.splice(0, seen.length, ...parts.slice(0, blocks.length));
  }
  const { blocks } = splitStreamingMarkdown(doc);
  assert.ok(blocks.length > 40, `${blocks.length} blocks`);
  for (const b of blocks) assert.equal(renders.get(b), 1, `rendered ${renders.get(b)}× : ${b.slice(0, 30)}`);
});

test('cuts only between whole blocks: fences, loose lists and tables stay in one piece', () => {
  const long = 'x'.repeat(400);
  const md = `${long}\n\n- a\n\n- b\n\n1. one\n\n2. two\n\n| h |\n|---|\n\n| r |\n\n\`\`\`js\nlet a;\n\nlet b;\n\`\`\`\n\nTail`;
  const { blocks, tail } = splitStreamingMarkdown(md);
  assert.equal(blocks.join('') + tail, md);
  // A list never starts a block: the paragraph before it is merged in.
  assert.deepEqual(blocks, [`${long}\n\n- a\n\n- b\n\n1. one\n\n2. two\n\n| h |\n|---|\n\n| r |\n\n`, '```js\nlet a;\n\nlet b;\n```\n\n']);
  assert.equal(tail, 'Tail');
});

// P2-009: what CommonMark reads as no fence, or as one HTML block, never
// changes where the stream is cut.
const lead = `${'x'.repeat(400)}\n\n`;

test('an indented code block or an inline ```span``` opens no fence: the blocks after it still settle', () => {
  for (const odd of ['    ```not a fence\n    still code\n\n', 'Use ```foo``` inline.\n\n']) {
    const md = `${lead}${odd}Next paragraph.\n\nThird paragraph.\n\nTail`;
    const { blocks, tail } = splitStreamingMarkdown(md);
    assert.equal(blocks.join('') + tail, md);
    assert.equal(tail, 'Tail', JSON.stringify(odd));
  }
});

test('a fence indented up to three spaces still holds its blank lines', () => {
  const md = `${lead}   \`\`\`js\n   let a;\n\nlet b;\n   \`\`\`\n\nTail`;
  // (An indented line never starts a block, so the paragraph before it is merged in.)
  assert.deepEqual(splitStreamingMarkdown(md).blocks, [`${lead}   \`\`\`js\n   let a;\n\nlet b;\n   \`\`\`\n\n`]);
});

test('blank lines inside a <details> / <div> block are not cuts', () => {
  const html = '<details>\n<summary>More</summary>\n\nBody text.\n\n<div>\n\ninner\n\n</div>\n\n</details>\n\n';
  const md = `${lead}${html}After.\n\nTail`;
  const { blocks, tail } = splitStreamingMarkdown(md);
  assert.deepEqual(blocks, [lead, html, 'After.\n\n']);
  assert.equal(tail, 'Tail');
});

// P3-012: a self-closing tag opens nothing, and a closing tag after text on
// its line still closes the block.
test('<div /> and a text-led </details> leave the stream cutting after them', () => {
  for (const html of ['<div />\n\n', '<details>\n<summary>More</summary>\n\nBody text.</details>\n\n']) {
    const md = `${lead}${html}Next paragraph.\n\nThird paragraph.\n\nTail`;
    const { blocks, tail } = splitStreamingMarkdown(md);
    assert.equal(blocks.join('') + tail, md);
    assert.equal(tail, 'Tail', JSON.stringify(html));
    assert.ok(blocks.includes('Third paragraph.\n\n'), JSON.stringify(blocks));
  }
});

test('finishing a stream releases the per-block memo', () => {
  let renders = 0;
  const next = streamingBlocksRenderer((md) => (renders++, `<x>${md.length}</x>`));
  const md = `${lead}Second.\n\nTail`;
  const parts = next(md);
  // The blocks put together are the whole document's html: they are kept.
  assert.deepEqual(next.finish(md, parts.join('')), parts);
  assert.deepEqual(next.finish(md, '<whole/>'), ['<whole/>']);
  renders = 0;
  next(md);
  assert.equal(renders, 3, 'every block renders again: nothing was kept');
});

test('incremental cursor scans only past settledOffset on appends instead of rescanning from byte 0', () => {
  const cursor = createStreamingMdCursor();
  for (let n = 40; n < doc.length + 40; n += 40) {
    const md = doc.slice(0, n);
    const inc = advanceStreamingMarkdown(md, cursor);
    const full = splitStreamingMarkdown(md);
    assert.deepEqual(inc.blocks, full.blocks);
    assert.equal(inc.tail, full.tail);
  }
  // Without incremental cursor, scanning every 40-char prefix from byte 0 scans O(N^2 / 80) chars (~1.3M chars).
  // With incremental cursor, total scanned chars stay O(N * avgBlockLen / 40) — well under 25% of quadratic.
  const quadraticChars = (doc.length * doc.length) / 80;
  assert.ok(
    cursor.scannedChars < quadraticChars * 0.25,
    `expected incremental scan (${cursor.scannedChars}) << quadratic (${Math.round(quadraticChars)})`,
  );
});

test('open unfinished code fences render as lightweight escaped HTML until closed', () => {
  let fullRenderCalls = 0;
  const next = streamingBlocksRenderer((md) => {
    fullRenderCalls++;
    return `<full>${md}</full>`;
  });
  const intro = `${'a'.repeat(350)}\n\nIntro paragraph.\n\n\`\`\`ts\n`;
  // Stream 5 chunks inside an unfinished code fence containing HTML special chars.
  const chunks = ['const x = 1 < 2;\n', 'const y = "a&b";\n', 'const z = x > 0;\n', 'console.log(y);\n'];
  let md = intro;
  let lastParts: string[] = [];
  for (const ch of chunks) {
    md += ch;
    const before = fullRenderCalls;
    lastParts = next(md);
    // Settled intro blocks rendered once on first call; open fence body never calls full renderer.
    if (md !== intro + chunks[0]) {
      assert.equal(fullRenderCalls, before, 'open fence delta must not invoke full markdown renderer');
    }
  }
  const tailHtml = lastParts.at(-1) ?? '';
  assert.ok(tailHtml.includes('streaming-fence'), 'renders lightweight streaming-fence wrapper');
  assert.ok(tailHtml.includes('&lt; 2') && tailHtml.includes('&amp;b'), 'escapes HTML entities safely');
  assert.equal(renderOpenFenceHtml('ts', '<script>').includes('<script>'), false);

  // Closing the fence promotes it to the full renderer.
  const beforeClose = fullRenderCalls;
  const closedParts = next(`${md}\`\`\`\n`);
  assert.ok(fullRenderCalls > beforeClose, 'closing fence triggers full markdown render');
  assert.ok((closedParts.at(-1) ?? '').includes('<full>'));
});
