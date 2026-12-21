import test from 'node:test';
import assert from 'node:assert/strict';
import { knownImports } from '../scripts/preloadGraph.ts';

function chunk(fileName: string, imports: string[] = [], dynamicImports: string[] = [], isEntry = false) {
  return { fileName, type: 'chunk' as const, imports, dynamicImports, isEntry };
}

test('shared routes keep preload hints for dependencies missing on a slower path', () => {
  const graph = knownImports({
    main: chunk('main', ['shared'], ['first', 'second'], true),
    shared: chunk('shared'),
    first: chunk('first', ['details'], ['join']),
    details: chunk('details'),
    second: chunk('second', [], ['late']),
    late: chunk('late', [], ['join']),
    join: chunk('join', ['style.css', 'external'], ['child']),
    'style.css': { type: 'asset' },
    child: chunk('child', [], ['join']),
  });
  assert.deepEqual(graph.get('child'), new Set(['main', 'shared', 'join', 'child']));
  assert.deepEqual(graph.get('first'), new Set(['main', 'shared', 'first', 'details']));
  assert.equal(graph.has('style.css'), false);
  assert.equal(graph.has('external'), false);
});

test('independent entry points, static cycles and unreachable imports remain isolated', () => {
  const graph = knownImports({
    main: chunk('main', ['a'], [], true),
    other: chunk('other', ['b'], [], true),
    a: chunk('a', ['b']),
    b: chunk('b', ['a'], ['later']),
    later: chunk('later'),
    unreachable: chunk('unreachable'),
  });
  assert.deepEqual(graph.get('later'), new Set(['a', 'b', 'later']));
  assert.equal(graph.has('unreachable'), false);
});
