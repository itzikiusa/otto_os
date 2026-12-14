export function fakeLog(names: string[], failed: string | null, on: string) {
  const lines = ['Started by user otto'];
  const stages: Record<string, unknown>[] = [];
  const blocks: { id: number; stage: number; lines: [number, number]; [k: string]: unknown }[] = [];
  let firstError: { line: number; stage: number; block: number } | undefined;
  names.forEach((name, i) => {
    const s0 = lines.length;
    lines.push('[Pipeline] { (' + name + ')');
    const b0 = lines.length;
    const fail = name === failed;
    lines.push('+ make ' + name.toLowerCase(), name + ' step output on ' + on, ...Array.from({ length: 40 }, (_, k) => name + ' detail ' + k));
    if (fail) lines.push('./src/cart.go:12:3: undefined: cartTotal', 'vendor/other.go:3:1: not in the repo', 'ERROR: script returned exit code 2');
    else lines.push('done');
    const b1 = lines.length;
    lines.push('[Pipeline] }');
    if (fail) firstError = { line: b1 - 1, stage: i + 1, block: i };
    blocks.push({ id: i, stage: i + 1, kind: 'shell', title: 'make ' + name.toLowerCase(), summary: fail ? 'exit 2' : 'exit 0', status: fail ? 'failed' : 'ok', lines: [b0, b1], bytes: [0, 0], errors: fail ? 1 : 0, warnings: 0, fields: { command: 'make ' + name.toLowerCase(), commands: 1, exit_code: fail ? 2 : 0 } });
    stages.push({ id: i + 1, parent: 0, depth: 1, name, kind: 'stage', status: fail ? 'failed' : 'success', lines: [s0, lines.length], bytes: [0, 0], blocks: 1, errors: fail ? 1 : 0, warnings: 0, ...(fail ? { first_error: b1 - 1 } : {}) });
  });
  lines.push('Finished: ' + (failed ? 'FAILURE' : 'SUCCESS'));
  const root = { id: 0, depth: 0, name: '', kind: 'root', status: failed ? 'failed' : 'success', lines: [0, lines.length], bytes: [0, 0], blocks: 0, errors: failed ? 1 : 0, warnings: 0 };
  const outline = { fetched: 100, total: 100, lines: lines.length, more: false, complete: true, result: failed ? 'FAILURE' : 'SUCCESS', errors: failed ? 1 : 0, warnings: 0, first_error: firstError, stages: [root, ...stages] };
  return { lines, blocks, outline };
}

/** The log routes (`/log/outline`, `blocks`, `block`, `lines`, `search`) over `fakeLog`. */
