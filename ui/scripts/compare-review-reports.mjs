#!/usr/bin/env node
// Reconcile two saved SARIF exports. No artifact reads or external references.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { compareReports, compareSavedReports, InputError } from '../src/modules/ide/security/compareReports.mjs';
export { compareReports };

async function main([a, b, ...args]) {
  if (!a || !b) throw new InputError('expected_two_report_files');
  const opts = { left: {}, right: {}, details: false };
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--details' && !opts.details) { opts.details = true; continue; }
    const match = /^--(left|right)-(repo|revision)$/.exec(args[i]);
    if (!match || opts[match[1]][match[2]] !== undefined || !args[i + 1] || args[i + 1].startsWith('--')) {
      throw new InputError('invalid_arguments');
    }
    opts[match[1]][match[2]] = args[++i];
  }
  const read = path => JSON.parse(readFileSync(path, 'utf8'));
  const comparison = await compareSavedReports(read(a), read(b), opts);
  console.log(JSON.stringify(comparison, null, 2));
  process.exitCode = comparison.status === 'ok' ? 0 : 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try { await main(process.argv.slice(2)); }
  catch (error) {
    console.log(JSON.stringify({ status: 'invalid', reason: error instanceof InputError ? error.message : 'unreadable_or_invalid_report' }));
    process.exitCode = 2;
  }
}
