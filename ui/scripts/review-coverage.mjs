#!/usr/bin/env node
// Coverage of saved, human-reviewed cases. No checkouts, credentials or network required.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { disposition, scorecard } from './review-scorecard.mjs';

const ecosystems = ['Go', 'Java', 'Angular', 'Svelte', 'Rust'];
const projects = ['single', 'multiple'];
const origins = ['production', 'test', 'generated', 'historical'];
const dimensions = ['direct', 'transitive', 'alternate_version', 'deep_conditional'];
const digest = fields => createHash('sha256').update(JSON.stringify(fields)).digest('hex');
const keyOf = (input, row) => digest([input.left.repository.trim(), input.left.revision.trim(),
  row.family.trim(), row.id.trim()]);
const compare = (a, b) => a < b ? -1 : a > b ? 1 : 0;
function check(condition) {
  if (!condition) throw new Error('inconsistent_register');
}
const counts = () => ({ unique: 0, confirmed: 0, incorrect: 0, accepted: 0,
  irrelevant: 0, duplicate: 0, undecided: 0, disagreements: 0 });

function population(registers) {
  const cases = new Map();
  const splits = new Map();
  let supplied = 0;
  for (const input of registers) {
    scorecard(input); // Fail closed on incomplete pairs and invalid or repeated decisions.
    const { repository } = input.left;
    const collection = input.category === 'lint' ? 'lint' :
      input.sampling === 'reference' ? 'reference' : 'project';
    const split = input.split ?? 'unassigned';
    check(['development', 'held_out', 'unassigned'].includes(split));
    for (const row of input.cases) {
      supplied++;
      const { language, family } = row;
      const project = row.project ?? 'unspecified';
      const origin = row.origin ?? 'unspecified';
      const labels = row.labels ?? [];
      check((projects.includes(project) || project === 'unspecified') &&
        (origins.includes(origin) || origin === 'unspecified') &&
        Array.isArray(labels) && labels.every(v => dimensions.includes(v)));
      const incident = row.incidentFamily?.trim();
      if (split !== 'unassigned') {
        check(incident);
        // Repository and incident family must both be isolated across partitions.
        for (const key of ['repository/' + repository.trim(), 'incident/' + incident]) {
          check(!splits.has(key) || splits.get(key) === split);
          splits.set(key, split);
        }
      }
      const identity = keyOf(input, row);
      const item = { collection, language, family, origin, project, split, incident,
        labels: [...new Set(labels)].sort(), ...disposition(row) };
      // A copy must never add weight or silently replace an earlier decision.
      const stamp = digest([item, row.reviews.map(r => [r.reviewer.trim().toLowerCase(), r.verdict, r.evidence]).sort(),
        row.resolution && [row.resolution.reviewer, row.resolution.verdict, row.resolution.evidence]]);
      const prior = cases.get(identity);
      check(!prior || prior.stamp === stamp);
      cases.set(identity, { ...item, stamp });
    }
  }
  return { supplied, cases };
}

export function coverage(registers) {
  const { supplied, cases } = population(registers);
  const cells = new Map();
  function cell(collection, language, project, origin) {
    const key = JSON.stringify([collection, language, project, origin]);
    if (!cells.has(key)) cells.set(key, { collection, language, project, origin, ...counts() });
    return cells.get(key);
  }
  for (const category of ['project', 'reference']) for (const language of ecosystems)
    for (const project of projects) for (const origin of origins) cell(category, language, project, origin);
  const summary = Object.fromEntries(['project', 'reference', 'lint'].map(k => [k, { ...counts(),
    evidence: Object.fromEntries(dimensions.map(v => [v, 0])) }]));
  let unassigned = 0;
  for (const item of cases.values()) {
    const { collection, language, project, origin, verdict, conflict, labels, split } = item;
    if (split === 'unassigned') unassigned++;
    for (const totals of [summary[collection], cell(collection, language, project, origin)]) {
      totals.unique++;
      totals[verdict]++;
      if (conflict) totals.disagreements++;
    }
    for (const flag of labels) summary[collection].evidence[flag]++;
  }
  const matrix = [...cells.entries()].sort(([a], [b]) => compare(a, b)).map(([, v]) => v);
  const missingCells = matrix.filter(row => !row.unique).length;
  const unresolved = matrix.reduce((sum, row) => sum + row.undecided, 0);
  const incomplete = missingCells || unresolved || unassigned ||
    matrix.some(row => row.project === 'unspecified' || row.origin === 'unspecified');
  return { version: 1, status: incomplete ? 'incomplete' : 'populated', supplied,
    unique: cases.size, copies: supplied - cases.size, missingCells, unresolved, unassigned, summary, matrix };
}

// The reviewer packet omits producer names, report membership, reasons and prior verdicts.
// The coordinator retains the registers and seed to reconstruct each assignment.
export function sample(registers, seed, perGroup, coordinator = false) {
  check(seed.trim() && Number.isSafeInteger(perGroup) && perGroup > 0);
  const { cases } = population(registers);
  const groups = new Map();
  for (const [key, item] of cases) {
    const { collection, language, family, project, origin, split } = item;
    const group = JSON.stringify([collection, language, family, project, origin, split]);
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push(digest([seed, key]));
  }
  const assignments = [...groups.values()].flatMap(keys => keys.sort().slice(0, perGroup)).sort();
  const packet = { version: 1, status: 'sampled', perGroup, population: cases.size, groups: groups.size,
    sampleId: digest(assignments), assignments: assignments.map(id => ({ id, verdict: 'undecided', evidence: '' })) };
  if (coordinator) {
    const selected = new Set(assignments);
    const key = new Map();
    for (const register of registers) for (const row of register.cases) {
      const id = digest([seed, keyOf(register, row)]);
      if (selected.has(id)) key.set(id, { id, repository: register.left.repository,
        revision: register.left.revision, family: row.family, caseId: row.id });
    }
    packet.key = assignments.map(id => key.get(id));
  }
  return packet;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const args = process.argv.slice(2);
    const sampling = ['--sample', '--key'].includes(args[0]);
    const files = sampling ? args.slice(3) : args;
    check(files.length > 0);
    const registers = files.map(path => JSON.parse(readFileSync(path, 'utf8')));
    const result = sampling ? sample(registers, args[1], Number(args[2]), args[0] === '--key') : coverage(registers);
    console.log(JSON.stringify(result));
    process.exitCode = result.status === 'incomplete' ? 2 : 0;
  } catch {
    console.log(JSON.stringify({ status: 'invalid', reason: 'check_registers_and_partition_assignments' }));
    process.exitCode = 3;
  }
}
