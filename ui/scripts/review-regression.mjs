#!/usr/bin/env node
// Offline regression checks for the reporting pipeline. The two inputs are
// already-reviewed snapshots, never checkouts or live integrations.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { coverage } from './review-coverage.mjs';
import { disposition } from './review-scorecard.mjs';

const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex');
const text = value => typeof value === 'string' && value.trim() !== '';
function check(ok) {
  if (!ok) throw new Error('invalid_snapshot');
}
function snapshot(registers) {
  check(Array.isArray(registers) && registers.length);
  // Validate independence, provenance, split isolation and all decisions
  // before comparing any counts. Duplicated imports are a regression here.
  const { supplied, unique } = coverage(registers);
  check(supplied === unique);
  const rows = new Map();
  for (const register of registers) {
    const { split, category, sampling, left, right } = register;
    // A candidate may be a new build of either producer. Changing producers
    // or rules instead changes the question the frozen cases answer.
    const producers = [left, right].map(side => [side.producer.trim(), side.configuration.trim()]);
    check(split === 'development' || split === 'held_out');
    for (const c of register.cases) {
      const { verdict } = disposition(c);
      check(verdict !== 'undecided' && text(c.owner) && text(c.additionReason));
      const id = digest([left.repository.trim(), left.revision.trim(), c.family.trim(), c.id.trim()]);
      const slice = { category, sampling, split, language: c.language, family: c.family };
      const label = digest([slice, c.incidentFamily, c.origin, c.project, [...new Set(c.labels)].sort(),
        producers, left.policy, left.scope, register.referenceSet, c.owner, c.additionReason, verdict,
        c.reviews.map(r => [r.reviewer, r.verdict, r.evidence]).sort(),
        c.resolution && [c.resolution.reviewer, c.resolution.verdict, c.resolution.evidence]]);
      const shape = digest([c.left, c.right, c.reason, c.explanation, c.causeEvidence,
        ...['left', 'right'].map(side => {
          const values = c.observations?.[side];
          return [values?.evidenceComplete, values?.repeated, values?.decisionMs !== undefined];
        })]);
      check(!rows.has(id));
      rows.set(id, { id, slice, label, shape, verdict, left: c.left, right: c.right });
    }
  }
  return rows;
}

function compare(before, after) {
  const groups = new Map();
  const counts = () => ({ cases: 0, left: 0, right: 0, confirmed: 0, incorrect: 0,
    leftConfirmed: 0, leftIncorrect: 0, rightConfirmed: 0, rightIncorrect: 0 });
  const sliceFor = row => {
    const key = JSON.stringify(row.slice);
    if (!groups.has(key)) groups.set(key, { ...row.slice, before: counts(), after: counts(),
      added: 0, lost: 0, relabelled: 0, changed: 0 });
    return groups.get(key);
  };
  function add(totals, row) {
    totals.cases++;
    totals.left += Number(row.left);
    totals.right += Number(row.right);
    if (['confirmed', 'incorrect'].includes(row.verdict)) {
      totals[row.verdict]++;
      const name = row.verdict === 'confirmed' ? 'Confirmed' : 'Incorrect';
      if (row.left) totals['left' + name]++;
      if (row.right) totals['right' + name]++;
    }
  }
  for (const [id, row] of before) {
    const group = sliceFor(row);
    add(group.before, row);
    const next = after.get(id);
    if (!next) group.lost++;
    else if (row.label !== next.label) group.relabelled++;
    else if (row.shape !== next.shape) group.changed++;
  }
  for (const [id, row] of after) {
    const group = sliceFor(row);
    add(group.after, row);
    if (!before.has(id)) group.added++;
  }
  const groupsSorted = [...groups.keys()].sort().map(key => groups.get(key));
  const fingerprint = rows => digest([...rows.keys()].sort().map(k => [k, rows.get(k).label]));
  // New data changes the evaluated population and needs a deliberate rebase.
  const status = groupsSorted.some(g => g.lost || g.relabelled || g.changed) ? 'regression'
    : groupsSorted.some(g => g.added) ? 'review_additions' : 'unchanged';
  return { version: 1, status, before: fingerprint(before), after: fingerprint(after), groups: groupsSorted };
}

try {
  const files = process.argv.slice(2);
  check(files.length === 2);
  const [before, after] = files.map(file => snapshot(JSON.parse(readFileSync(file, 'utf8'))));
  const result = compare(before, after);
  console.log(JSON.stringify(result));
  process.exitCode = { unchanged: 0, regression: 1, review_additions: 2 }[result.status];
} catch {
  console.log(JSON.stringify({ status: 'invalid', reason: 'check_frozen_registers' }));
  process.exitCode = 3;
}
